package com.cardinalcarto.cardinal

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTimestamp
import android.media.AudioTrack
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.os.SystemClock
import android.util.Log
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.util.ArrayDeque
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * Navigation's voice from on-device synthesis, on `cardinal/speech/player`
 * (`PlatformPcmPlayer` in `pcm_player.dart`, which lists the methods): mono float
 * samples, written as they're made, played through an [AudioTrack] tagged as navigation
 * guidance, as `flutter_tts`'s voice is, so the system routes and mixes it as such: over
 * a car's speakers, and through Do Not Disturb.
 *
 * It takes no audio focus: [SpeechFocus] holds that around a batch of announcements, as
 * Dart says, and the track plays whether it's held or not.
 *
 * Each utterance has a track of its own, made, fed and let go of on the player's thread,
 * never the main thread, which only queues what Dart sends. Samples come faster than
 * they're played, and all of an utterance's are kept here until played (a 10 s
 * announcement is under 1 MB), fed to the track as it has room. A track that runs dry,
 * as when synthesis falls behind, plays silence until more comes, and carries on: the
 * utterance ends only when it's finished or stopped.
 *
 * Once an utterance is finished and all its samples are in the track, the track is fed
 * silence until its timestamp says the last of them has been heard (counting the
 * output's latency, a Bluetooth speaker's too), or its playback head where it has no
 * timestamp, and only then is `finish` answered, for Dart to give focus back. Feeding it
 * silence keeps it playing: a track left with less than its buffer's worth holds it back
 * unplayed. One that stops moving for three seconds (longer than an output takes to
 * switch, as to a car's Bluetooth) is given up on, and `finish` answered false.
 *
 * A phone call doesn't stop it, as it didn't stop `flutter_tts`'s voice: what's played
 * then is the system's to mute or mix. Nor does a route change: the system moves the
 * track to the new output and it carries on.
 */
class PcmPlayer(messenger: BinaryMessenger) : MethodChannel.MethodCallHandler {
    private val methods = MethodChannel(messenger, "cardinal/speech/player")
    private val main = Handler(Looper.getMainLooper())
    private val thread = Executors.newSingleThreadExecutor { Thread(it, "cardinal-speech-player") }

    /** The utterance started and not yet stopped or ended; on the main thread. */
    private var current: Utterance? = null

    /** Whether a voice is being recorded, when the voice can't speak ([VoiceRecorder]). */
    var recording: () -> Boolean = { false }

    /** Whether an utterance is under way, finishing included: no voice is recorded then. */
    val active: Boolean get() = current != null

    init {
        methods.setMethodCallHandler(this)
    }

    fun dispose() {
        methods.setMethodCallHandler(null)
        current?.stop(null)
        current = null
        thread.shutdown()
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            // iOS's audio session's; nothing to set up here.
            "prepare" -> result.success(null)
            "start" -> start(call.argument<Number>("sampleRate")?.toInt() ?: 0, result)
            "write" -> {
                (call.arguments as? FloatArray)?.let { current?.write(it) }
                result.success(null)
            }
            "finish" -> current?.finish(result) ?: result.success(false)
            "stop" -> {
                val utterance = current
                current = null
                utterance?.stop(result) ?: result.success(null)
            }
            else -> result.notImplemented()
        }
    }

    private fun start(sampleRate: Int, result: MethodChannel.Result) {
        if (recording()) {
            result.error("busy", "A voice is being recorded", null)
            return
        }
        if (sampleRate <= 0) {
            result.error("unavailable", "No sample rate", null)
            return
        }
        // Cut off: its finish, if it's waiting, is answered false.
        current?.stop(null)
        val utterance = Utterance(sampleRate, result)
        current = utterance
        try {
            thread.execute(utterance)
        } catch (e: RejectedExecutionException) {
            current = null
            result.error("unavailable", "The player is gone", null)
        }
    }

    private enum class Outcome { PLAYED, STOPPED, FAILED }

    /**
     * One utterance: samples queued from the main thread, played on the player's thread
     * (its [run]), which answers `start`, `finish` and `stop` back on the main thread.
     */
    private inner class Utterance(
        private val rate: Int,
        private var started: MethodChannel.Result?,
    ) : Runnable {
        private val lock = ReentrantLock()
        private val changed = lock.newCondition()
        private val queue = ArrayDeque<FloatArray>()
        private var finishing = false
        private var stopped = false

        // The main thread's.
        private var finished: MethodChannel.Result? = null
        private val stops = ArrayList<MethodChannel.Result>()

        fun write(samples: FloatArray) {
            lock.withLock {
                if (finishing || stopped || samples.isEmpty()) return
                queue.addLast(samples)
                changed.signal()
            }
        }

        fun finish(result: MethodChannel.Result) {
            finished?.success(false)
            finished = result
            lock.withLock {
                finishing = true
                changed.signal()
            }
        }

        /** Stops it; [result], if any, is answered once it's quiet. */
        fun stop(result: MethodChannel.Result?) {
            result?.let { stops.add(it) }
            lock.withLock {
                stopped = true
                changed.signal()
            }
        }

        override fun run() {
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
            // Not made if stopped while the one before it was still winding down.
            val track = if (lock.withLock { stopped }) null else open()
            main.post { opened(track != null) }
            val outcome = if (track == null) {
                Outcome.FAILED
            } else {
                try {
                    play(track)
                } catch (e: RuntimeException) {
                    Log.w(TAG, "speech: playing failed", e)
                    Outcome.FAILED
                } finally {
                    close(track)
                }
            }
            main.post { ended(outcome) }
        }

        private fun opened(ok: Boolean) {
            val result = started ?: return
            started = null
            when {
                ok -> result.success(null)
                // Stopped before it began; Dart knows.
                lock.withLock { stopped } -> result.success(null)
                else -> result.error("unavailable", "Couldn't open the audio output", null)
            }
        }

        private fun ended(outcome: Outcome) {
            if (current === this) current = null
            finished?.success(outcome == Outcome.PLAYED)
            finished = null
            stops.forEach { it.success(null) }
            stops.clear()
        }

        private fun open(): AudioTrack? {
            val minimum = AudioTrack.getMinBufferSize(
                rate,
                AudioFormat.CHANNEL_OUT_MONO,
                AudioFormat.ENCODING_PCM_FLOAT,
            )
            if (minimum <= 0) {
                Log.w(TAG, "speech: can't play $rate Hz ($minimum)")
                return null
            }
            val track = try {
                AudioTrack.Builder()
                    .setAudioAttributes(
                        AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_ASSISTANCE_NAVIGATION_GUIDANCE)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                            .build(),
                    )
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
                            .setSampleRate(rate)
                            .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                            .build(),
                    )
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .setBufferSizeInBytes(maxOf(minimum, rate * BYTES_PER_FRAME * BUFFER_MS / 1000))
                    .build()
            } catch (e: RuntimeException) {
                Log.w(TAG, "speech: couldn't make a track", e)
                return null
            }
            if (track.state != AudioTrack.STATE_INITIALIZED) {
                Log.w(TAG, "speech: the track didn't initialize")
                track.release()
                return null
            }
            return try {
                track.play()
                track
            } catch (e: IllegalStateException) {
                Log.w(TAG, "speech: the track didn't play", e)
                track.release()
                null
            }
        }

        private fun close(track: AudioTrack) {
            try {
                track.pause()
                track.flush()
            } catch (e: IllegalStateException) {
                // Released under it, as by the audio server dying: nothing to stop.
            }
            track.release()
        }

        /** Feeds [track] the utterance until it's played out, stopped or the track fails. */
        private fun play(track: AudioTrack): Outcome {
            val silence = FloatArray(rate * PIECE_MS / 1000)
            val stamp = AudioTimestamp()
            // The samples being written, and how far.
            var samples: FloatArray? = null
            var offset = 0
            // The utterance's frames written to the track.
            var written = 0L
            // The track's playback head, as last seen moving, and when.
            var head = -1L
            var moved = SystemClock.elapsedRealtime()
            while (true) {
                var draining = false
                lock.withLock {
                    while (true) {
                        if (stopped) return Outcome.STOPPED
                        if (samples == null) samples = queue.pollFirst()
                        if (samples != null) break
                        if (finishing) {
                            draining = true
                            break
                        }
                        // Synthesis is behind: the track plays out what it has, then
                        // silence, until more comes.
                        changed.await()
                        // Time waiting for synthesis does not count as an output stall.
                        head = -1L
                    }
                }
                val now = SystemClock.elapsedRealtime()
                val at = track.playbackHeadPosition.toLong() and 0xffffffffL
                if (at != head) {
                    head = at
                    moved = now
                } else if (now - moved > STALL_MS) {
                    Log.w(TAG, "speech: the track stopped at $at of $written")
                    return Outcome.FAILED
                }
                if (!draining) {
                    val piece = samples!!
                    val n = track.write(piece, offset, piece.size - offset, AudioTrack.WRITE_NON_BLOCKING)
                    if (n < 0) {
                        Log.w(TAG, "speech: the track took no samples ($n)")
                        return Outcome.FAILED
                    }
                    offset += n
                    written += n
                    if (offset == piece.size) {
                        samples = null
                        offset = 0
                    } else {
                        // The track is full.
                        pause()
                    }
                    continue
                }
                // All of it is in the track: has it been heard?
                val stamped = track.getTimestamp(stamp)
                if (stamped && stamp.framePosition >= written) return Outcome.PLAYED
                // Without a timestamp, by the head; with one that's stuck, by the head
                // well past the end, where any speaker's latency would have been made up.
                if (!stamped && at >= written) return Outcome.PLAYED
                if (at >= written + rate.toLong() * LATENCY_MS / 1000) return Outcome.PLAYED
                // Silence, as much as it takes, then a moment for it to play.
                while (true) {
                    val n = track.write(silence, 0, silence.size, AudioTrack.WRITE_NON_BLOCKING)
                    if (n < 0) {
                        Log.w(TAG, "speech: the track took no silence ($n)")
                        return Outcome.FAILED
                    }
                    if (n < silence.size) break
                }
                pause()
            }
        }

        /** Waits a moment, or until stopped. */
        private fun pause() {
            lock.withLock {
                if (!stopped) changed.await(PIECE_MS.toLong(), TimeUnit.MILLISECONDS)
            }
        }
    }

    private companion object {
        const val TAG = "cardinal"
        const val BYTES_PER_FRAME = 4

        /**
         * The track's buffer: enough to ride out the player's thread being late, as on a
         * phone busy synthesizing, and little enough for speech to start soon after its
         * first samples (a track starts once its buffer is full).
         */
        const val BUFFER_MS = 200

        /** How long the player's thread waits for room in the track. */
        const val PIECE_MS = 20

        /** As long as an output's latency is taken to be at most (see [Utterance.play]). */
        const val LATENCY_MS = 1000

        /** How long a track's head may stand still, fed, before it's given up on. */
        const val STALL_MS = 3000L
    }
}
