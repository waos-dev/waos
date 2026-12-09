use std::time::{Duration, UNIX_EPOCH};

use waos_cap_clocks::{MonotonicClock, SimulatedClock, SystemClock};

#[tokio::test]
async fn simulated_clock_advances_and_wakes_waiters() {
    let start = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let clock = SimulatedClock::new(start);
    assert_eq!(clock.now_nanos(), 0);
    assert_eq!(clock.now(), start);

    let waiter = {
        let clock = clock.clone();
        tokio::spawn(async move {
            clock.wait_for(5_000).await;
            clock.now_nanos()
        })
    };

    tokio::task::yield_now().await;
    clock.advance(Duration::from_nanos(5_000));

    assert_eq!(waiter.await.unwrap(), 5_000);
    assert_eq!(clock.now(), start + Duration::from_nanos(5_000));
}
