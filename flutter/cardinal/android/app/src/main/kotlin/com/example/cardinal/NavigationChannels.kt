package com.cardinalcarto.cardinal

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

/**
 * Navigation's platform channels: `cardinal/navigation`, for the notification and its
 * permission and for speech's audio focus ([SpeechFocus]), and `cardinal/navigation/fixes`,
 * navigation's own location updates ([NavigationFixes]).
 *
 * Other native help navigation needs can go on `cardinal/navigation` beside these.
 *
 * Methods, from Dart:
 * - `show` `{title, text?, glyph?, glyphFont?, channel, end, subText?, detail?, chip?,
 *   chipGlyph?, chipGlyphFont?, badge?, progress?, open?, directions?}` (`NavigationNotice`): shows
 *   the notification, starting [NavigationService] if it isn't running.
 * - `hide`: stops [NavigationService], and with it the notification.
 * - `alert` `{key, title, text?, badge?, actions, channel, quiet}` (`NavigationAlert`):
 *   shows one of go mode's alerts ([NavigationAlerts]).
 * - `cancelAlert` `key`: takes it away.
 * - `requestNotificationPermission`: asks for `POST_NOTIFICATIONS` on Android 13 and
 *   later, answering whether notifications may be posted.
 * - `requestSpeechFocus`: takes audio focus for speech, unless it's held, answering whether
 *   it's held.
 * - `abandonSpeechFocus`: gives it back, if it's held.
 *
 * And to Dart: `end`, when the notification's End is tapped; `answer` `{key, answer}`,
 * when an alert's action is; and `open` `open`, when a notification that opens the app
 * past itself is tapped ([open]), such as `go` for go mode's screen, or `directions`
 * for its Directions.
 */
class NavigationChannels(
    private val context: Context,
    messenger: BinaryMessenger,
) : MethodChannel.MethodCallHandler {
    /**
     * The activity showing the app, which permissions are asked through; null while the
     * engine runs without one, for a car (see [AppEngine]).
     */
    var activity: Activity? = null

    private val methods = MethodChannel(messenger, "cardinal/navigation")
    private val fixes = EventChannel(messenger, "cardinal/navigation/fixes")
    private val fixHandler = NavigationFixes(context)
    private val speechFocus = SpeechFocus(context)
    private var permissionResult: MethodChannel.Result? = null

    init {
        methods.setMethodCallHandler(this)
        fixes.setStreamHandler(fixHandler)
        NavigationService.onEnd = { methods.invokeMethod("end", null) }
        NavigationAlerts.onAnswer = { key, answer ->
            methods.invokeMethod("answer", mapOf("key" to key, "answer" to answer))
        }
    }

    /** A notification asked the app to open [open], past itself. */
    fun open(open: String) {
        methods.invokeMethod("open", open)
    }

    fun dispose() {
        NavigationService.onEnd = null
        NavigationAlerts.onAnswer = null
        NavigationService.hide(context)
        fixHandler.onCancel(null)
        speechFocus.abandon()
        methods.setMethodCallHandler(null)
        fixes.setStreamHandler(null)
        permissionResult?.success(false)
        permissionResult = null
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "show" -> {
                NavigationService.show(
                    context,
                    NavigationService.Notice.of(call.arguments as? Map<*, *> ?: emptyMap<Any, Any>()),
                )
                result.success(null)
            }
            "alert" -> {
                (call.arguments as? Map<*, *>)?.let {
                    NavigationAlerts.show(context, NavigationAlerts.Alert.of(it))
                }
                result.success(null)
            }
            "cancelAlert" -> {
                (call.arguments as? String)?.let { NavigationAlerts.cancel(context, it) }
                result.success(null)
            }
            "hide" -> {
                NavigationService.hide(context)
                result.success(null)
                AppEngine.tripEnded()
            }
            "requestNotificationPermission" -> requestNotificationPermission(result)
            "requestSpeechFocus" -> result.success(speechFocus.request())
            "abandonSpeechFocus" -> {
                speechFocus.abandon()
                result.success(null)
            }
            else -> result.notImplemented()
        }
    }

    private fun requestNotificationPermission(result: MethodChannel.Result) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED
        ) {
            result.success(true)
            return
        }
        // One request at a time; a second waits on nothing and is told no. So is one
        // with no activity to ask through.
        val activity = activity
        if (permissionResult != null || activity == null) {
            result.success(false)
            return
        }
        permissionResult = result
        activity.requestPermissions(
            arrayOf(Manifest.permission.POST_NOTIFICATIONS),
            PERMISSION_REQUEST,
        )
    }

    fun onRequestPermissionsResult(requestCode: Int, grantResults: IntArray) {
        if (requestCode != PERMISSION_REQUEST) return
        val granted = grantResults.firstOrNull() == PackageManager.PERMISSION_GRANTED
        // What was posted while it wasn't allowed wasn't shown; post it again now.
        if (granted) NavigationService.repost()
        permissionResult?.success(granted)
        permissionResult = null
    }

    private companion object {
        const val PERMISSION_REQUEST = 7301
    }
}
