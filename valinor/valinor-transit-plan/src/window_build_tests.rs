//! Window builds: the days ahead the current window holds, and builds that don't hold the writer.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::state::{StateConfig, TransitState};
use crate::testing::{june_15, synthetic_timetable};

const WAIT: Duration = Duration::from_secs(20);

fn state_with_days_ahead(days: u32) -> TransitState {
    let config = StateConfig {
        window_days_ahead: days,
        ..StateConfig::default()
    };
    TransitState::new(synthetic_timetable(), config).expect("state builds")
}

/// A departure two days ahead uses the current window when it holds those days, and a window of
/// its own when it doesn't.
#[test]
fn days_ahead_serve_later_departures_from_the_current_window() {
    let now = june_15(12, 0);
    let departure = june_15(9, 0) + 2 * 86_400;

    let wide = state_with_days_ahead(3);
    let current = wide.pin(now).expect("pin now");
    let later = wide
        .pin_for_departure(now, departure, departure + 3600)
        .expect("pin later");
    assert!(
        Arc::ptr_eq(&later, &current),
        "the current window holds the day"
    );

    let narrow = state_with_days_ahead(0);
    let current = narrow.pin(now).expect("pin now");
    let later = narrow
        .pin_for_departure(now, departure, departure + 3600)
        .expect("pin later");
    assert!(
        !Arc::ptr_eq(&later.window, &current.window),
        "a window of its own"
    );
    assert!(current.window.dates.len() < wide.pin(now).expect("pin").window.dates.len());
}

/// While one window is being built, queries for the current window and for other dates go on,
/// and a second query for the same dates waits and reuses that build.
#[test]
fn a_window_build_holds_only_its_own_dates() {
    let state = Arc::new(state_with_days_ahead(0));
    let now = june_15(12, 0);
    let current = state.pin(now).expect("pin now");
    let blocked_departure = june_15(9, 0) + 2 * 86_400;
    let other_departure = june_15(9, 0) + 3 * 86_400;
    let blocked_dates = crate::window::required_dates(
        state.data_set(),
        blocked_departure,
        blocked_departure + 3600,
    )
    .expect("dates");

    // Stand in for a long build of `blocked_dates`: hold its gate.
    let gate = Arc::new(Mutex::new(()));
    state
        .building_gates()
        .lock()
        .expect("gates")
        .insert(blocked_dates, Arc::clone(&gate));
    let held = gate.lock().expect("gate");

    let (first_tx, first_rx) = mpsc::channel();
    let (second_tx, second_rx) = mpsc::channel();
    for tx in [first_tx, second_tx] {
        let state = Arc::clone(&state);
        thread::spawn(move || {
            let pinned = state.pin_for_departure(now, blocked_departure, blocked_departure + 3600);
            tx.send(
                pinned
                    .map(|s| Arc::clone(&s.window))
                    .map_err(|e| e.to_string()),
            )
            .expect("send");
        });
    }
    thread::sleep(Duration::from_millis(200));
    assert!(
        first_rx.try_recv().is_err(),
        "waits for the build of its dates"
    );

    // Meanwhile the current window, and a window of other dates, are served.
    let (tx, rx) = mpsc::channel();
    {
        let state = Arc::clone(&state);
        thread::spawn(move || {
            let pinned = state.pin(now).map(|s| Arc::clone(&s.window));
            let other = state
                .pin_for_departure(now, other_departure, other_departure + 3600)
                .map(|s| Arc::clone(&s.window));
            tx.send((
                pinned.map_err(|e| e.to_string()),
                other.map_err(|e| e.to_string()),
            ))
            .expect("send");
        });
    }
    let (pinned, other) = rx
        .recv_timeout(WAIT)
        .expect("not blocked by the other build");
    assert!(Arc::ptr_eq(&pinned.expect("pin"), &current.window));
    other.expect("other dates");

    drop(held);
    let first = first_rx.recv_timeout(WAIT).expect("first").expect("built");
    let second = second_rx
        .recv_timeout(WAIT)
        .expect("second")
        .expect("built");
    assert!(Arc::ptr_eq(&first, &second), "one build for both");
}
