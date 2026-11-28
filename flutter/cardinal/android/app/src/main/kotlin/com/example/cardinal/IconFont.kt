package com.cardinalcarto.cardinal

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Typeface
import android.util.Log
import io.flutter.FlutterInjector

/**
 * Draws icons from the app's icon font (`CardinalIcons.ttf`, among Flutter's assets), so
 * the notification and a car's screen show the maneuver icons the phone's screen does.
 */
object IconFont {
    private const val TAG = "CardinalIcons"
    private const val FONT = "assets/fonts/CardinalIcons.ttf"

    private var loaded = false
    private var typeface: Typeface? = null

    /**
     * The font's icon at [codePoint], centered in a square of [size] pixels, in [color];
     * null if the font can't be loaded.
     */
    fun draw(context: Context, codePoint: Int, size: Int, color: Int): Bitmap? {
        val typeface = typeface(context) ?: return null
        val bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            this.typeface = typeface
            textSize = size * 0.9f
            textAlign = Paint.Align.CENTER
            this.color = color
        }
        val metrics = paint.fontMetrics
        Canvas(bitmap).drawText(
            String(Character.toChars(codePoint)),
            size / 2f,
            size / 2f - (metrics.ascent + metrics.descent) / 2f,
            paint,
        )
        return bitmap
    }

    private fun typeface(context: Context): Typeface? {
        if (!loaded) {
            loaded = true
            typeface = try {
                val key = FlutterInjector.instance().flutterLoader().getLookupKeyForAsset(FONT)
                Typeface.createFromAsset(context.assets, key)
            } catch (e: RuntimeException) {
                Log.w(TAG, "Couldn't load the icon font", e)
                null
            }
        }
        return typeface
    }
}
