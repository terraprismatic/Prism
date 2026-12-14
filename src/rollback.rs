use std::marker::PhantomData;
use std::time::Duration;

use ggrs::{
    Config, DesyncDetection, Frame, GgrsError, GgrsEvent, GgrsRequest, InputStatus,
    NonBlockingSocket, P2PSession, PlayerType, PredictRepeatLast, SessionBuilder, SessionState,
};
use serde::{Deserialize, Serialize};

pub const FPS: usize = 60;
pub const MAX_PREDICTION: usize = 8;
pub const DEFAULT_DELAY: u8 = 1;

/// Logical held-button state. Adapters map game-specific input flags to it.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Buttons(u16);

impl Buttons {
    pub const UP: u16 = 1 << 0;
    pub const DOWN: u16 = 1 << 1;
    pub const LEFT: u16 = 1 << 2;
    pub const RIGHT: u16 = 1 << 3;
    pub const SHOT: u16 = 1 << 4;
    pub const BOMB: u16 = 1 << 5;
    pub const FOCUS: u16 = 1 << 6;
    pub const CHARGE: u16 = 1 << 7;
    pub const MASK: u16 = (1 << 8) - 1;

    pub const fn new(bits: u16) -> Self {
        Self(bits & Self::MASK)
    }

    pub const fn bits(self) -> u16 {
        self.0 & Self::MASK
    }
}

/// The game owns the snapshot and decides which fields form the stable checksum.
/// Frame numbers identify the state immediately before applying that frame's input.
pub trait Simulation {
    type Snapshot: Clone + 'static;

    fn capture(&mut self) -> Result<(Self::Snapshot, u128), String>;
    fn restore(&mut self, state: &Self::Snapshot) -> Result<(), String>;
    fn step(&mut self, frame: Frame, inputs: [Buttons; 2]) -> Result<(), String>;
    fn confirm_through(&mut self, frame: Frame) -> Result<(), String>;
}

#[derive(Debug, thiserror::Error)]
pub enum RollbackError {
    #[error("{0}")]
    Network(#[from] GgrsError),
    #[error("Game simulation failed: {0}")]
    Simulation(String),
    #[error("Prediction state for frame {0} is unavailable.")]
    MissingFrame(Frame),
    #[error("Expected simulation frame {expected}, received {actual}.")]
    FrameOrder { expected: Frame, actual: Frame },
    #[error("Input delay must be between 0 and 3 frames.")]
    InvalidDelay,
    #[error("The opponent disconnected.")]
    Disconnected,
    #[error("Game states diverged at frame {frame} ({local:032x} and {peer:032x}).")]
    Desync {
        frame: Frame,
        local: u128,
        peer: u128,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Seat {
    Host,
    Guest,
}

impl Seat {
    fn local(self) -> usize {
        usize::from(self == Self::Guest)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tick {
    Synchronizing,
    Waiting,
    Advanced {
        frame: Frame,
        confirmed: Frame,
        rewound: u8,
    },
}

struct Rules<S, A>(PhantomData<(S, A)>);

impl<S, A> Config for Rules<S, A>
where
    S: Clone + 'static,
    A: Clone + Eq + std::hash::Hash + std::fmt::Debug + 'static,
{
    type Input = Buttons;
    type InputPredictor = PredictRepeatLast;
    type State = S;
    type Address = A;
}

fn builder<S, A>() -> Result<SessionBuilder<Rules<S, A>>, GgrsError>
where
    S: Clone + 'static,
    A: Clone + Eq + std::hash::Hash + std::fmt::Debug + 'static,
{
    SessionBuilder::new()
        .with_num_players(2)?
        .with_max_prediction_window(MAX_PREDICTION)
        .with_fps(FPS)
}

pub struct Rollback<S: Simulation, A: Clone + Eq + std::hash::Hash + std::fmt::Debug + 'static> {
    game: S,
    session: P2PSession<Rules<S::Snapshot, A>>,
    seat: Seat,
    frame: Frame,
    confirmed: Frame,
    wait_frames: u32,
    ended: bool,
}

impl<S, A> Rollback<S, A>
where
    S: Simulation,
    A: Clone + Eq + std::hash::Hash + std::fmt::Debug + 'static,
{
    pub fn start(
        game: S,
        seat: Seat,
        peer: A,
        delay: u8,
        socket: impl NonBlockingSocket<A> + 'static,
    ) -> Result<Self, RollbackError> {
        if delay > 3 {
            return Err(RollbackError::InvalidDelay);
        }
        let session = builder()?
            .with_input_delay(usize::from(delay))
            .with_desync_detection_mode(DesyncDetection::On { interval: 60 })
            .with_disconnect_notify_delay(Duration::from_millis(500))
            .with_disconnect_timeout(Duration::from_secs(5))
            .add_player(PlayerType::Local, seat.local())?
            .add_player(PlayerType::Remote(peer), 1 - seat.local())?
            .start_p2p_session(socket)?;
        Ok(Self {
            game,
            session,
            seat,
            frame: 0,
            confirmed: -1,
            wait_frames: 0,
            ended: false,
        })
    }

    pub fn game(&self) -> &S {
        &self.game
    }

    pub fn tick(&mut self, local: Buttons) -> Result<Tick, RollbackError> {
        if self.ended {
            return Err(RollbackError::Disconnected);
        }
        let result = self.advance(local);
        self.ended = result.is_err();
        result
    }

    fn advance(&mut self, local: Buttons) -> Result<Tick, RollbackError> {
        self.session.poll_remote_clients();
        for event in self.session.events() {
            match event {
                GgrsEvent::Disconnected { .. } => return Err(RollbackError::Disconnected),
                GgrsEvent::DesyncDetected {
                    frame,
                    local_checksum,
                    remote_checksum,
                    ..
                } => {
                    return Err(RollbackError::Desync {
                        frame,
                        local: local_checksum,
                        peer: remote_checksum,
                    });
                }
                GgrsEvent::WaitRecommendation { skip_frames } => self.wait_frames = skip_frames,
                _ => {}
            }
        }
        if self.session.current_state() == SessionState::Synchronizing {
            return Ok(Tick::Synchronizing);
        }
        if self.wait_frames > 0 {
            self.wait_frames -= 1;
            return Ok(Tick::Waiting);
        }
        self.session.add_local_input(self.seat.local(), local)?;
        let requests = match self.session.advance_frame() {
            Ok(requests) => requests,
            Err(GgrsError::PredictionThreshold) => return Ok(Tick::Waiting),
            Err(GgrsError::NotSynchronized) => return Ok(Tick::Synchronizing),
            Err(error) => return Err(error.into()),
        };
        let rewound = process(&mut self.game, &mut self.frame, requests)?;
        let confirmed = self.session.confirmed_frame().min(self.frame - 1);
        if confirmed > self.confirmed {
            self.game
                .confirm_through(confirmed)
                .map_err(RollbackError::Simulation)?;
            self.confirmed = confirmed;
        }
        Ok(Tick::Advanced {
            frame: self.frame,
            confirmed: self.confirmed,
            rewound,
        })
    }
}

fn process<S, A>(
    game: &mut S,
    current_frame: &mut Frame,
    requests: Vec<GgrsRequest<Rules<S::Snapshot, A>>>,
) -> Result<u8, RollbackError>
where
    S: Simulation,
    A: Clone + Eq + std::hash::Hash + std::fmt::Debug + 'static,
{
    let mut rewound = 0;
    for request in requests {
        match request {
            GgrsRequest::SaveGameState { cell, frame } => {
                if frame != *current_frame {
                    return Err(RollbackError::FrameOrder {
                        expected: *current_frame,
                        actual: frame,
                    });
                }
                let (state, hash) = game.capture().map_err(RollbackError::Simulation)?;
                cell.save(frame, Some(state), Some(hash));
            }
            GgrsRequest::LoadGameState { cell, frame } => {
                let snapshot = cell.load().ok_or(RollbackError::MissingFrame(frame))?;
                game.restore(&snapshot).map_err(RollbackError::Simulation)?;
                rewound = (*current_frame - frame).clamp(0, i32::from(u8::MAX)) as u8;
                *current_frame = frame;
            }
            GgrsRequest::AdvanceFrame { inputs } => {
                let [(left, left_status), (right, right_status)] = inputs.as_slice() else {
                    return Err(RollbackError::Simulation(
                        "expected two input streams".to_owned(),
                    ));
                };
                if [*left_status, *right_status].contains(&InputStatus::Disconnected) {
                    return Err(RollbackError::Disconnected);
                }
                let input = [Buttons::new(left.bits()), Buttons::new(right.bits())];
                game.step(*current_frame, input)
                    .map_err(RollbackError::Simulation)?;
                *current_frame += 1;
            }
        }
    }
    Ok(rewound)
}

/// Exercise the same save/load/step path offline, rewinding up to seven frames
/// on every tick and asking GGRS to compare each recomputed checksum.
pub fn sync_test<S: Simulation>(
    game: &mut S,
    input_log: impl IntoIterator<Item = [Buttons; 2]>,
) -> Result<(), RollbackError> {
    let mut session = builder::<S::Snapshot, usize>()?
        .with_check_distance(MAX_PREDICTION - 1)
        .start_synctest_session()?;
    let mut frame = 0;
    for [left, right] in input_log {
        session.add_local_input(0, left)?;
        session.add_local_input(1, right)?;
        process(game, &mut frame, session.advance_frame()?)?;
    }
    Ok(())
}
