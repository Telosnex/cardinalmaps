package com.cardinalcarto.cardinal

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat

/**
 * Go mode's alerts: heads-up notifications (quiet ones, while the app is in front) on their own high-priority channel, apart from
 * [NavigationService]'s ongoing one: the approach alert ("Get off at Pine St & 8th Ave in
 * 3 min"), and the question with its answers ("Still on the 44?" with I'm on it and I
 * got off). A departure that left without the rider is never an alert: the ongoing
 * notification just says it.
 *
 * Dart words each, and keys it (`NavigationAlert`). An action's answer goes back to Dart
 * with the alert's key through [Answers], a receiver, so answering needs neither the app's
 * screen nor a service started: the engine runs while the trip does. The alert goes as
 * it's answered; Dart takes it away when it's answered in the app ([cancel]).
 */
object NavigationAlerts {
    private const val CHANNEL_ID = "go_alerts"

    /** Every alert's ID; each is told from the others by its tag, its key. */
    private const val NOTIFICATION_ID = 7310
    private const val ACTION_ANSWER = "com.cardinalcarto.cardinal.navigation.ANSWER"
    private const val EXTRA_KEY = "key"
    private const val EXTRA_ANSWER = "answer"

    /** Called with an alert's key and an action's answer; null while no engine hears it. */
    var onAnswer: ((key: String, answer: String) -> Unit)? = null

    /** An alert, as Dart words it. */
    data class Alert(
        val key: String,
        val title: String,
        val text: String?,
        val badge: Badge?,
        /** Each action's label and answer. */
        val actions: List<Pair<String, String>>,
        /** The channel's name. */
        val channel: String,
        /** Posted without a heads-up, sound or vibration: the app is in front. */
        val quiet: Boolean = false,
    ) {
        companion object {
            fun of(map: Map<*, *>) = Alert(
                key = map["key"] as? String ?: "",
                title = map["title"] as? String ?: "",
                text = map["text"] as? String,
                badge = Badge.of(map["badge"] as? Map<*, *>),
                actions = (map["actions"] as? List<*>).orEmpty().mapNotNull {
                    val action = it as? Map<*, *> ?: return@mapNotNull null
                    val label = action["label"] as? String ?: return@mapNotNull null
                    val answer = action["answer"] as? String ?: return@mapNotNull null
                    label to answer
                },
                channel = map["channel"] as? String ?: "",
                quiet = map["quiet"] as? Boolean ?: false,
            )
        }
    }

    /** Shows [alert] as a heads-up, if notifications may be posted. */
    fun show(context: Context, alert: Alert) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            // High: it peeks over whatever is on screen, with the device's sound. Created
            // each time, which only renames it, to follow the device's language.
            val channel = NotificationChannel(
                CHANNEL_ID,
                alert.channel,
                NotificationManager.IMPORTANCE_HIGH,
            ).apply {
                setShowBadge(false)
                lockscreenVisibility = android.app.Notification.VISIBILITY_PUBLIC
            }
            context.getSystemService(NotificationManager::class.java)
                .createNotificationChannel(channel)
        }
        val builder = NotificationCompat.Builder(context, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(alert.title)
            .setContentText(alert.text)
            .setLargeIcon(alert.badge?.let { NoticeArt.badge(context, it) })
            .setCategory(NotificationCompat.CATEGORY_NAVIGATION)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
            .setAutoCancel(true)
            // In the shade only while the app is in front, where go mode says the same.
            .setSilent(alert.quiet)
            // Opens go mode's screen, where the alert's notice is too.
            .setContentIntent(openIntent(context, "go", request(alert.key, "")))
        for ((label, answer) in alert.actions) {
            val intent = Intent(context, Answers::class.java)
                .setAction(ACTION_ANSWER)
                .putExtra(EXTRA_KEY, alert.key)
                .putExtra(EXTRA_ANSWER, answer)
            builder.addAction(
                0,
                label,
                PendingIntent.getBroadcast(
                    context,
                    request(alert.key, answer),
                    intent,
                    PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
                ),
            )
        }
        NotificationManagerCompat.from(context).notify(alert.key, NOTIFICATION_ID, builder.build())
    }

    /** Takes away the alert keyed [key], if it's showing. */
    fun cancel(context: Context, key: String) {
        NotificationManagerCompat.from(context).cancel(key, NOTIFICATION_ID)
    }

    /** A request code of its own for [key]'s [answer], so their intents aren't shared. */
    private fun request(key: String, answer: String) = "$key/$answer".hashCode()

    /** Takes an alert's answer to Dart, taking the alert away. */
    class Answers : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            if (intent.action != ACTION_ANSWER) return
            val key = intent.getStringExtra(EXTRA_KEY) ?: return
            val answer = intent.getStringExtra(EXTRA_ANSWER) ?: return
            cancel(context, key)
            onAnswer?.invoke(key, answer)
        }
    }
}
