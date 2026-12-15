//! Periodic session garbage collection.
//!
//! Expired sessions are swept on a fixed interval, and once no session remains the
//! decrypted vault is dropped from memory. This bounds how long plaintext secrets
//! can outlive the configured unlock timeout when no request arrives (FR-15).

use std::time::Duration;

use crate::AppState;

/// Sweep interval. Must stay well under the 60s bound from NFR-04.
pub const GC_INTERVAL: Duration = Duration::from_secs(30);

/// Start the background sweep task. Idempotent per `AppState` clone.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(GC_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            ticker.tick().await;
            state.cleanup_expired_sessions();
        }
    });
}
