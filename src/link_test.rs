//! Real peer transport and timing, with generated movement in place of a
//! native game. One display sample per second avoids UI work on the tick path.
use crate::rollback::{Buttons, Rollback, RollbackError, Seat, Tick};
use crate::rooms::{Role, RoomSocket};
use crate::th19_replay;
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(period: u32) -> u32;
    fn timeEndPeriod(period: u32) -> u32;
}

/// Keep Windows timer quantization below one tick during the paced test.
/// A stopped or cancelled session releases the request immediately.
#[must_use]
pub struct FrameTimer {
    #[cfg(windows)]
    active: bool,
}

impl FrameTimer {
    pub fn request() -> Self {
        Self {
            // SAFETY: Both functions take a period in milliseconds by value.
            #[cfg(windows)]
            active: unsafe { timeBeginPeriod(1) == 0 },
        }
    }
}

impl Drop for FrameTimer {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.active {
            // SAFETY: Balance exactly one successful request at the same period.
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Metrics {
    pub delay: u8,
    pub ping_ms: Option<u128>,
    pub peak_rollback: u8,
    pub waits: u32,
    pub hz: f32,
}

pub async fn run(
    socket: RoomSocket,
    role: Role,
    auto: u8,
    delay: watch::Receiver<Option<u8>>,
    mut publish: impl FnMut(Metrics),
) -> Result<(), RollbackError> {
    let (seat, remote) = match role {
        Role::Host => (Seat::Host, 1),
        Role::Guest => (Seat::Guest, 0),
    };
    let _timer = FrameTimer::request();
    let mut current = delay.borrow().unwrap_or(auto);
    let mut session = Rollback::start(th19_replay::initial(), seat, remote, current, socket)?;
    let mut frame = 0usize;
    let mut deadline = tokio::time::Instant::now();
    let mut start = Instant::now();
    let mut count = 0;
    let mut stats = Metrics::default();
    loop {
        tokio::time::sleep_until(deadline).await;
        let requested = delay.borrow().unwrap_or(auto);
        if requested != current {
            session.set_delay(requested)?;
            current = requested;
        }
        let buttons = if (frame / 6 + remote).is_multiple_of(2) {
            Buttons::LEFT | Buttons::SHOT
        } else {
            Buttons::RIGHT | Buttons::FOCUS
        };
        match session.tick(Buttons::new(buttons))? {
            Tick::Synchronizing => start = Instant::now(),
            Tick::Waiting { rewound } => {
                stats.waits += 1;
                stats.peak_rollback = stats.peak_rollback.max(rewound);
            }
            Tick::Advanced {
                frame: next,
                rewound,
                ..
            } => {
                frame = next as usize;
                count += 1;
                stats.peak_rollback = stats.peak_rollback.max(rewound);
            }
        }
        let elapsed = start.elapsed();
        if elapsed >= Duration::from_secs(1) {
            stats.hz = count as f32 / elapsed.as_secs_f32();
            stats.ping_ms = session.ping_ms();
            stats.delay = current;
            publish(stats);
            stats = Metrics::default();
            count = 0;
            start = Instant::now();
        }
        deadline += session.tick_interval();
        // Prevent a suspended machine from attempting minutes of catch-up.
        if deadline.elapsed() > Duration::from_millis(100) {
            deadline = tokio::time::Instant::now();
        }
    }
}
