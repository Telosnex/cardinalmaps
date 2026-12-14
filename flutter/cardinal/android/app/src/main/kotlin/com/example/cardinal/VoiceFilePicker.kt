package com.cardinalcarto.cardinal

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.widget.Toast
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodChannel
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.concurrent.thread

/** One temporary document grant. Neither the URI nor the original file goes to Dart. */
class VoiceFilePicker(
    private val app: Context,
    messenger: BinaryMessenger,
    private val activity: () -> Activity?,
) {
    companion object {
        const val REQUEST = 0x5646
        private const val SAVED_REQUEST = "cardinal.voiceFileRequest"
    }

    private val channel = MethodChannel(messenger, "cardinal/speech/audio_file")
    private val main = Handler(Looper.getMainLooper())
    private var owner: Activity? = null
    private var pending: MethodChannel.Result? = null
    private var requestId: Long? = null
    val awaitingRecreation get() = requestId != null && owner == null

    // A task dismissed from Recents while the picker is up may never come back.
    private val abandon = Runnable {
        cancel()
        AppEngine.destroyIfIdle()
    }

    init {
        channel.setMethodCallHandler { call, result ->
            val screen = activity()
            if (call.method != "pick") {
                result.notImplemented()
            } else if (screen == null || pending != null) {
                result.error("unavailable", null, null)
            } else {
                val intent = Intent(Intent.ACTION_OPEN_DOCUMENT)
                    .addCategory(Intent.CATEGORY_OPENABLE)
                    .setType("audio/*")
                try {
                    screen.startActivityForResult(intent, REQUEST)
                    owner = screen
                    requestId = SystemClock.elapsedRealtimeNanos()
                    pending = result
                } catch (_: RuntimeException) {
                    result.error("unavailable", null, null)
                }
            }
        }
    }

    // "Don't keep activities" destroys the caller while DocumentsUI is in front.
    // Persist only a correlation ID. The consent and reply stay in the live engine.
    fun saveRequest(screen: Activity, state: Bundle) {
        if (owner === screen) requestId?.let { state.putLong(SAVED_REQUEST, it) }
    }

    fun activityGone(screen: Activity) {
        if (owner !== screen) return
        owner = null
        if (screen.isFinishing) cancel()
        else main.postDelayed(abandon, 10 * 60_000L)
    }

    fun activityCreated(screen: Activity, state: Bundle?) {
        if (!awaitingRecreation) return
        main.removeCallbacks(abandon)
        if (state?.getLong(SAVED_REQUEST) == requestId) owner = screen
        else cancel()
    }

    private fun cancel() {
        requestId = null
        val result = pending
        pending = null
        result?.success(null)
    }

    fun dispose() {
        main.removeCallbacks(abandon)
        channel.setMethodCallHandler(null)
        requestId = null
        pending = null
        owner = null
    }

    fun picked(screen: Activity, code: Int, uri: Uri?) {
        if (owner !== screen) {
            // The process itself died or the task expired. Never import without
            // the original Dart request and its consent.
            if (code == Activity.RESULT_OK) {
                Toast.makeText(screen, "Voice import interrupted. Choose the file again.", Toast.LENGTH_LONG).show()
            }
            return
        }
        owner = null
        requestId = null
        val result = pending ?: return
        if (code != Activity.RESULT_OK) {
            pending = null
            result.success(null)
            return
        }
        thread(name = "Voice file") {
            val clip = try {
                require(uri != null && uri.scheme == "content")
                // A document provider may offer only part of a backing file.
                app.contentResolver.openAssetFileDescriptor(uri, "r")!!.use { fd ->
                    val source = MediaExtractor()
                    try {
                        source.setDataSource(fd)
                        decodeClip(source)
                    } finally {
                        source.release()
                    }
                }
            } catch (_: Exception) {
                null
            }
            main.post {
                if (pending === result) {
                    pending = null
                    if (clip == null) result.error("invalid_audio", null, null)
                    else result.success(clip)
                }
            }
        }
    }
}

/** Stop at eight seconds of decoded frames, regardless of the file's declared length. */
private fun decodeClip(source: MediaExtractor): Map<String, Any> {
    val track = (0 until source.trackCount).first {
        source.getTrackFormat(it).getString(MediaFormat.KEY_MIME)?.startsWith("audio/") == true
    }
    source.selectTrack(track)
    val format = source.getTrackFormat(track)
    val decoder = MediaCodec.createDecoderByType(format.getString(MediaFormat.KEY_MIME)!!)
    try {
        decoder.configure(format, null, null, 0)
        decoder.start()
        val info = MediaCodec.BufferInfo()
        val clip = MonoClip()
        var ended = false
        val deadline = SystemClock.elapsedRealtime() + 30_000
        while (!clip.full) {
            check(SystemClock.elapsedRealtime() < deadline)
            if (!ended) {
                val input = decoder.dequeueInputBuffer(1_000)
                if (input >= 0) {
                    val size = source.readSampleData(decoder.getInputBuffer(input)!!, 0)
                    if (size < 0) {
                        decoder.queueInputBuffer(input, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                        ended = true
                    } else {
                        decoder.queueInputBuffer(input, 0, size, source.sampleTime, 0)
                        source.advance()
                    }
                }
            }
            val output = decoder.dequeueOutputBuffer(info, 1_000)
            if (output < 0) continue
            try {
                if (info.size > 0 && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0) {
                    // getOutputBuffer sets position and limit to the valid range.
                    clip.append(decoder.getOutputBuffer(output)!!, decoder.getOutputFormat(output))
                }
            } finally {
                decoder.releaseOutputBuffer(output, false)
            }
            if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) break
        }
        return clip.result()
    } finally {
        decoder.release()
    }
}

private class MonoClip {
    private var rate = 0
    private var samples = FloatArray(0)
    private var count = 0
    val full get() = rate != 0 && count == samples.size

    fun append(buffer: ByteBuffer, format: MediaFormat) {
        val sampleRate = format.getInteger(MediaFormat.KEY_SAMPLE_RATE)
        val channels = format.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
        require(channels in 1..8 && sampleRate in 8000..192000)
        if (rate == 0) {
            rate = sampleRate
            samples = FloatArray(rate * 8)
        }
        require(rate == sampleRate)
        val encoding = if (format.containsKey(MediaFormat.KEY_PCM_ENCODING)) {
            format.getInteger(MediaFormat.KEY_PCM_ENCODING)
        } else AudioFormat.ENCODING_PCM_16BIT
        val bytes = when (encoding) {
            AudioFormat.ENCODING_PCM_16BIT -> 2
            AudioFormat.ENCODING_PCM_FLOAT -> 4
            else -> error("Unsupported PCM")
        }
        buffer.order(ByteOrder.nativeOrder())
        val frames = minOf(buffer.remaining() / (channels * bytes), samples.size - count)
        repeat(frames) {
            var sum = 0f
            repeat(channels) {
                sum += if (bytes == 2) buffer.short / 32768f else buffer.float
            }
            require(sum.isFinite())
            samples[count++] = (sum / channels).coerceIn(-1f, 1f)
        }
    }

    fun result(): Map<String, Any> {
        require(count > 0)
        return mapOf("sampleRate" to rate, "samples" to if (full) samples else samples.copyOf(count))
    }
}
