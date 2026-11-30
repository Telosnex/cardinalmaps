//! Uploads for tests: valid ones the phone could send, distinct by hour of week.

use valinor_trace_report::ValidUpload;

/// The JSON of a valid upload whose rows are at `hour` (0 to 167), with a speed row, a control
/// row, or both.
pub(crate) fn upload_json(hour: u8, speed: bool, control: bool) -> String {
    let speed_rows = if speed {
        format!(
            r#"[{{"tile": 792230, "district": 6, "class": "primary", "default_kph": 56,
                 "hour_of_week": {hour}, "pace_bin": 2, "metres": 1840, "seconds": 162}}]"#
        )
    } else {
        "[]".to_owned()
    };
    let control_rows = if control {
        format!(
            r#"[{{"tile": 792230, "district": 6, "control": "signal", "movement": "left",
                 "hour_of_week": {hour}, "count": 2, "queued_seconds": 71}}]"#
        )
    } else {
        "[]".to_owned()
    };
    format!(
        r#"{{"schema_version": 1, "routing_release": "2026-11-11",
            "speed_rows": {speed_rows}, "control_rows": {control_rows}}}"#
    )
}

/// A valid upload at `hour`, with both tables.
pub(crate) fn upload(hour: u8) -> ValidUpload {
    ValidUpload::from_json(upload_json(hour, true, true).as_bytes()).expect("valid")
}
