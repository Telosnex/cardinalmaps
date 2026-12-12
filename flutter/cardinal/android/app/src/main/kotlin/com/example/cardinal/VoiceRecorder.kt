package com.cardinalcarto.cardinal

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioRecordingConfiguration
import android.media.MediaRecorder
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.util.Log
import androidx.annotation.RequiresApi
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import kotlin.math.sqrt

/**
 * Recording a voice for navigation's spoken directions, on `cardinal/speech/recorder`,
 * with its levels on `cardinal/speech/recorder/levels` (`PlatformVoiceRecorder` in
 * `voice_recorder.dart`, which lists the methods and events).
 *
 * `start` asks for `RECORD_AUDIO` if the app hasn't it, through the activity showing the
 * app ([activity]); the answer to the system's question decides how it's answered:
 * `denied` if the system will ask again, `permanentlyDenied` if it won't (after "Don't
 * ask again", or a second refusal). The answer goes to the activity that asked, so it's
 * lost if that activity is destroyed with the question up (as with a car keeping the
 * engine): then `start` is answered as the permission stands ([activityGone]), as Dart
 * waits on it, and starts nothing else until it's answered.
 *
 * It records mono float samples from an [AudioRecord] on a thread of its own, at 24 kHz,
 * which the system resamples to, or the first rate the device takes of the others in
 * [RATES]. The source is `VOICE_RECOGNITION`, which the compatibility definition holds
 * to a flat response with no noise suppression or automatic gain: the voice as it is,
 * for a voice to be made from, the same from one phone to the next. The samples stay in
 * memory, never written anywhere, until `stop` hands them over or `cancel` drops them.
 *
 * It won't record while navigation's voice is speaking ([PcmPlayer.active]): `start` is
 * answered `busy`. Nor will the voice speak while it records.
 *
 * A recording stops by itself at its longest, and when it's cut off: the system silences
 * it for a call or another app that takes the microphone (Android 10 and later), or the
 * microphone fails. Either is sent as an event, and what came before is kept for `stop`.
 */
class VoiceRecorder(
    private val context: Context,
    messenger: BinaryMessenger,
    private val player: PcmPlayer,
    /** The activity showing the app, which permission is asked through, if any. */
    private val activity: () -> Activity?,
) : MethodChannel.MethodCallHandler, EventChannel.StreamHandler {
    private val methods = MethodChannel(messenger, "cardinal/speech/recorder")
    private val levels = EventChannel(messenger, "cardinal/speech/recorder/levels")
    private val main = Handler(Looper.getMainLooper())
    private var sink: EventChannel.EventSink? = null

    /** The recording under way, or one that stopped by itself and `stop` hasn't taken. */
    private var recording: Recording? = null

    /** The last recording's thread, which the next waits for before opening the microphone. */
    private var lastThread: Thread? = null

    /** The `start` waiting for the person's answer to the system's question. */
    private var asking: Start? = null

    private class Start(val id: Int, val maxMillis: Long, val result: MethodChannel.Result) {
        /** The activity the system's question was asked through, which its answer goes to. */
        var owner: Activity? = null
    }

    init {
        methods.setMethodCallHandler(this)
        levels.setStreamHandler(this)
        player.recording = { recording?.done == false }
    }

    fun dispose() {
        methods.setMethodCallHandler(null)
        levels.setStreamHandler(null)
        player.recording = { false }
        cancel()
        asking = null
        sink = null
    }

    override fun onListen(arguments: Any?, events: EventChannel.EventSink) {
        sink = events
    }

    override fun onCancel(arguments: Any?) {
        sink = null
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "start" -> start(
                Start(
                    call.argument<Number>("id")?.toInt() ?: 0,
                    call.argument<Number>("maxMillis")?.toLong() ?: DEFAULT_MAX_MILLIS,
                    result,
                ),
            )
            "stop" -> stop(result)
            "cancel" -> {
                cancel()
                result.success(null)
            }
            else -> result.notImplemented()
        }
    }

    private fun start(start: Start) {
        cancel()
        // Dart asks one at a time; an earlier one still waiting is let go of.
        asking?.let { it.result.success("unavailable") }
        asking = null
        if (granted()) {
            begin(start)
            return
        }
        val activity = activity()
        if (activity == null) {
            // Asked again from the phone's screen, the system can still show its question.
            start.result.success("denied")
            return
        }
        start.owner = activity
        asking = start
        activity.requestPermissions(arrayOf(Manifest.permission.RECORD_AUDIO), PERMISSION_REQUEST)
    }

    private fun granted() = context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) ==
        PackageManager.PERMISSION_GRANTED

    /**
     * [activity] shows the app: if the one the question was asked through was recreated,
     * the answer comes to this one.
     */
    fun activityShown(activity: Activity) {
        val start = asking ?: return
        if (start.owner == null) start.owner = activity
    }

    /**
     * [activity] is gone. If the question was asked through it, the answer won't come,
     * unless it's only being recreated, when it goes to the activity that replaces it
     * ([activityShown]). So `start` is answered now, as the permission stands: recording,
     * if it was allowed and an activity is still there to record from; `unavailable` if
     * none is; `denied` if it wasn't allowed.
     */
    fun activityGone(activity: Activity) {
        val start = asking ?: return
        if (start.owner !== activity) return
        start.owner = null
        if (activity.isChangingConfigurations) return
        asking = null
        when {
            !granted() -> start.result.success("denied")
            activity() == null -> start.result.success("unavailable")
            else -> begin(start)
        }
    }

    fun onRequestPermissionsResult(requestCode: Int, grantResults: IntArray) {
        if (requestCode != PERMISSION_REQUEST) return
        val start = asking ?: return
        asking = null
        when {
            grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED -> begin(start)
            // Cut off rather than answered, as by another question shown over it.
            grantResults.isEmpty() -> start.result.success("denied")
            (
                activity()?.shouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO)
                    ?: true
                ) -> start.result.success("denied")
            else -> start.result.success("permanentlyDenied")
        }
    }

    private fun begin(start: Start) {
        if (player.active) {
            start.result.success("busy")
            return
        }
        val recording = Recording(start.id, start.maxMillis, lastThread)
        recording.started = start.result
        this.recording = recording
        lastThread = recording.thread
        recording.thread.start()
    }

    private fun stop(result: MethodChannel.Result) {
        val recording = recording ?: return result.success(null)
        if (recording.done) {
            this.recording = null
            result.success(recording.answer())
            return
        }
        recording.stops.add(result)
        recording.stopping = true
    }

    private fun cancel() {
        val recording = recording ?: return
        this.recording = null
        recording.cancelled = true
        recording.stopping = true
    }

    /**
     * One recording, on a thread of its own, which answers `start` and `stop` back on the
     * main thread.
     */
    private inner class Recording(
        private val id: Int,
        private val maxMillis: Long,
        private val after: Thread?,
    ) : Runnable {
        val thread = Thread(this, "cardinal-voice-recorder")

        @Volatile var stopping = false

        /** Whether the system has silenced it, for a call or another app. */
        @Volatile private var silenced = false

        // The main thread's.
        var started: MethodChannel.Result? = null
        var done = false
        var cancelled = false
        val stops = ArrayList<MethodChannel.Result>()

        // The recording thread's, until it's done.
        private var rate = 0
        private val pieces = ArrayList<FloatArray>()
        private var frames = 0
        private var interrupted = false
        private var limit = false
        private var watcher: AudioManager.AudioRecordingCallback? = null

        override fun run() {
            after?.join()
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
            val record = if (stopping) null else open()
            main.post { opened(record != null) }
            if (record != null) {
                try {
                    capture(record)
                } catch (e: RuntimeException) {
                    Log.w(TAG, "speech: recording failed", e)
                    interrupted = true
                } finally {
                    close(record)
                }
            }
            main.post { ended() }
        }

        private fun opened(ok: Boolean) {
            val result = started ?: return
            started = null
            if (ok) {
                result.success("started")
            } else {
                if (recording === this) recording = null
                result.success("unavailable")
            }
        }

        private fun ended() {
            done = true
            if (cancelled || recording !== this) {
                stops.forEach { it.success(null) }
                stops.clear()
                return
            }
            if (stops.isNotEmpty()) {
                recording = null
                val answer = answer()
                stops.forEach { it.success(answer) }
                stops.clear()
                return
            }
            // Stopped by itself: kept for `stop`.
            val end = if (interrupted) "interrupted" else "limit"
            sink?.success(mapOf("id" to id, "end" to end))
        }

        /** What `stop` answers: all its samples, as one. */
        fun answer(): Map<String, Any> {
            val samples = FloatArray(frames)
            var at = 0
            for (piece in pieces) {
                piece.copyInto(samples, at)
                at += piece.size
            }
            return mapOf("samples" to samples, "sampleRate" to rate, "interrupted" to interrupted)
        }

        // Asked for before a recording is made (VoiceRecorder.start).
        @SuppressLint("MissingPermission")
        private fun open(): AudioRecord? {
            for (rate in RATES) {
                val minimum = AudioRecord.getMinBufferSize(
                    rate,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_FLOAT,
                )
                if (minimum <= 0) continue
                val record = try {
                    AudioRecord(
                        MediaRecorder.AudioSource.VOICE_RECOGNITION,
                        rate,
                        AudioFormat.CHANNEL_IN_MONO,
                        AudioFormat.ENCODING_PCM_FLOAT,
                        maxOf(minimum, rate * BYTES_PER_FRAME * BUFFER_MS / 1000),
                    )
                } catch (e: RuntimeException) {
                    Log.w(TAG, "speech: can't record at $rate Hz", e)
                    continue
                }
                if (record.state != AudioRecord.STATE_INITIALIZED) {
                    record.release()
                    continue
                }
                try {
                    record.startRecording()
                } catch (e: IllegalStateException) {
                    Log.w(TAG, "speech: the microphone didn't start", e)
                    record.release()
                    return null
                }
                if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
                    // Another app has the microphone, on Android 9 and earlier.
                    Log.w(TAG, "speech: the microphone is taken")
                    record.release()
                    return null
                }
                this.rate = rate
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) watch(record)
                return record
            }
            Log.w(TAG, "speech: no rate the microphone takes")
            return null
        }

        /** Watches for the system silencing [record]. */
        @RequiresApi(Build.VERSION_CODES.Q)
        private fun watch(record: AudioRecord) {
            val session = record.audioSessionId
            val watch = object : AudioManager.AudioRecordingCallback() {
                override fun onRecordingConfigChanged(configs: MutableList<AudioRecordingConfiguration>) {
                    if (configs.any { it.clientAudioSessionId == session && it.isClientSilenced }) {
                        silenced = true
                    }
                }
            }
            record.registerAudioRecordingCallback(context.mainExecutor, watch)
            watcher = watch
        }

        private fun capture(record: AudioRecord) {
            val most = (rate.toLong() * maxMillis / 1000).coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
            val piece = rate * LEVEL_MS / 1000
            while (!stopping) {
                val size = minOf(piece, most - frames)
                if (size <= 0) {
                    limit = true
                    return
                }
                val buffer = FloatArray(size)
                val n = record.read(buffer, 0, size, AudioRecord.READ_BLOCKING)
                if (n < 0) {
                    Log.w(TAG, "speech: the microphone failed ($n)")
                    interrupted = true
                    return
                }
                if (silenced) {
                    // What came with it is silence the system put in.
                    Log.i(TAG, "speech: recording silenced by the system")
                    interrupted = true
                    return
                }
                if (n == 0) continue
                pieces.add(if (n == size) buffer else buffer.copyOf(n))
                frames += n
                val level = rms(buffer, n)
                main.post { if (recording === this && !cancelled) sink?.success(level) }
            }
        }

        private fun close(record: AudioRecord) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                watcher?.let { record.unregisterAudioRecordingCallback(it) }
            }
            try {
                record.stop()
            } catch (e: IllegalStateException) {
                // Never started, or released under it.
            }
            record.release()
        }
    }

    private companion object {
        const val TAG = "cardinal"
        const val PERMISSION_REQUEST = 7302
        /** As `defaultMaxRecording` in `voice_recorder.dart`. */
        const val DEFAULT_MAX_MILLIS = 8_000L
        const val BYTES_PER_FRAME = 4

        /** The microphone's buffer, well beyond how often it's read. */
        const val BUFFER_MS = 500

        /** How much is read at a time, and so how often a level is sent. */
        const val LEVEL_MS = 50

        /** What's recorded at: 24 kHz, the voice's own rate, else the first the device takes. */
        val RATES = intArrayOf(24000, 48000, 44100, 16000)

        fun rms(samples: FloatArray, count: Int): Double {
            var sum = 0.0
            for (i in 0 until count) sum += samples[i].toDouble() * samples[i]
            return sqrt(sum / count)
        }
    }
}
