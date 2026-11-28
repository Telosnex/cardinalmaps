package com.cardinalcarto.cardinal

import androidx.car.app.navigation.model.Maneuver

/**
 * Android Auto's kind for a maneuver the phone names as the router does ([type] and
 * [modifier], the names of `ManeuverType` and `ManeuverModifier` in
 * `flutter/routing`), where traffic keeps to the left or the right.
 *
 * The car's own screen shows the app's icon whatever this says; it's for instrument
 * clusters and head-up displays that draw their own arrows. What has no kind of
 * Android Auto's is [Maneuver.TYPE_UNKNOWN], and so shows the icon alone.
 */
fun carManeuverType(type: String?, modifier: String?, leftHandTraffic: Boolean): Int {
    val left = when (modifier) {
        "sharpLeft", "left", "slightLeft" -> true
        "sharpRight", "right", "slightRight" -> false
        // A U-turn goes across the oncoming side.
        "uTurn" -> !leftHandTraffic
        else -> null
    }
    val turn = when (modifier) {
        "uTurn" -> if (left == true) Maneuver.TYPE_U_TURN_LEFT else Maneuver.TYPE_U_TURN_RIGHT
        "sharpLeft" -> Maneuver.TYPE_TURN_SHARP_LEFT
        "left" -> Maneuver.TYPE_TURN_NORMAL_LEFT
        "slightLeft" -> Maneuver.TYPE_TURN_SLIGHT_LEFT
        "straight" -> Maneuver.TYPE_STRAIGHT
        "slightRight" -> Maneuver.TYPE_TURN_SLIGHT_RIGHT
        "right" -> Maneuver.TYPE_TURN_NORMAL_RIGHT
        "sharpRight" -> Maneuver.TYPE_TURN_SHARP_RIGHT
        else -> null
    }
    return when (type) {
        "turn", "endOfRoad", "notification" -> turn ?: Maneuver.TYPE_UNKNOWN
        "continue_" -> turn ?: Maneuver.TYPE_STRAIGHT
        "newName" -> turn ?: Maneuver.TYPE_NAME_CHANGE
        "depart" -> Maneuver.TYPE_DEPART
        "arrive" -> when (left) {
            true -> Maneuver.TYPE_DESTINATION_LEFT
            false -> Maneuver.TYPE_DESTINATION_RIGHT
            null ->
                if (modifier == "straight") {
                    Maneuver.TYPE_DESTINATION_STRAIGHT
                } else {
                    Maneuver.TYPE_DESTINATION
                }
        }
        "merge" -> when (left) {
            true -> Maneuver.TYPE_MERGE_LEFT
            false -> Maneuver.TYPE_MERGE_RIGHT
            null -> Maneuver.TYPE_MERGE_SIDE_UNSPECIFIED
        }
        "onRamp" -> when (modifier) {
            "uTurn" ->
                if (left == true) {
                    Maneuver.TYPE_ON_RAMP_U_TURN_LEFT
                } else {
                    Maneuver.TYPE_ON_RAMP_U_TURN_RIGHT
                }
            "sharpLeft" -> Maneuver.TYPE_ON_RAMP_SHARP_LEFT
            "left" -> Maneuver.TYPE_ON_RAMP_NORMAL_LEFT
            "slightLeft" -> Maneuver.TYPE_ON_RAMP_SLIGHT_LEFT
            "slightRight" -> Maneuver.TYPE_ON_RAMP_SLIGHT_RIGHT
            "right" -> Maneuver.TYPE_ON_RAMP_NORMAL_RIGHT
            "sharpRight" -> Maneuver.TYPE_ON_RAMP_SHARP_RIGHT
            else -> Maneuver.TYPE_UNKNOWN
        }
        "offRamp" -> when (modifier) {
            "slightLeft" -> Maneuver.TYPE_OFF_RAMP_SLIGHT_LEFT
            "left", "sharpLeft" -> Maneuver.TYPE_OFF_RAMP_NORMAL_LEFT
            "slightRight" -> Maneuver.TYPE_OFF_RAMP_SLIGHT_RIGHT
            "right", "sharpRight" -> Maneuver.TYPE_OFF_RAMP_NORMAL_RIGHT
            else -> Maneuver.TYPE_UNKNOWN
        }
        "fork" -> when (left) {
            true -> Maneuver.TYPE_FORK_LEFT
            false -> Maneuver.TYPE_FORK_RIGHT
            null -> Maneuver.TYPE_UNKNOWN
        }
        // Around clockwise where traffic keeps left, and counterclockwise otherwise.
        "roundabout", "rotary", "roundaboutTurn" ->
            if (leftHandTraffic) {
                Maneuver.TYPE_ROUNDABOUT_ENTER_CW
            } else {
                Maneuver.TYPE_ROUNDABOUT_ENTER_CCW
            }
        "exitRoundabout", "exitRotary" ->
            if (leftHandTraffic) {
                Maneuver.TYPE_ROUNDABOUT_EXIT_CW
            } else {
                Maneuver.TYPE_ROUNDABOUT_EXIT_CCW
            }
        else -> Maneuver.TYPE_UNKNOWN
    }
}
