use std::time::Duration;

use prism_netplay::compatibility::{Fingerprint, Manifest, Mismatch, PatchIdentity};
use prism_netplay::rollback::{Buttons, Rollback, Seat, Tick};
use prism_netplay::room_server::{ServerConfig, router};
use prism_netplay::rooms::{ConnectedRoom, Invite, Role, Route, connect};

use prism_th19::input::Poll;
use prism_th19::movement::{Movement, Sample};

fn start_state() -> Sample {
    let player = Movement {
        position: [0, 40000],
        velocity: [0; 2],
        direction: 0,
        focus: 0,
        speeds: [512, 256, 362, 181],
        history: [[0, 40000]; 33],
    };
    Sample {
        poll: Poll {
            previous: Default::default(),
            current: Default::default(),
        },
        movement: Some([player.clone(), player]),
    }
}

fn action(frame: i32, seat: usize) -> Buttons {
    if frame >= 96 {
        return Buttons::default();
    }
    Buttons::new(match (seat, frame % 24 < 12) {
        (0, true) => Buttons::RIGHT | Buttons::UP | Buttons::SHOT,
        (0, false) => Buttons::LEFT | Buttons::FOCUS,
        (_, true) => Buttons::LEFT | Buttons::CHARGE,
        (_, false) => Buttons::RIGHT | Buttons::DOWN | Buttons::FOCUS,
    })
}

fn manifest() -> Manifest {
    Manifest {
        protocol: 1,
        simulation: 1,
        executable: Fingerprint(
            hex::decode("8918fb39d511c9906ef769c6dd2761e7cb44ded5b7c4c1cd99c8992d12c078e9")
                .unwrap()
                .try_into()
                .unwrap(),
        ),
        game_data: Fingerprint([1; 32]),
        patch_engine: None,
        patch_settings: Fingerprint([1; 32]),
        patches: vec![],
    }
}

async fn pair(url: &str, host: Manifest, guest: Manifest) -> (ConnectedRoom, ConnectedRoom) {
    let invite = Invite::generate();
    let host_code = invite.clone();
    let host_url = url.to_owned();
    let host = tokio::spawn(async move { connect(&host_url, host_code, Role::Host, &host).await });
    let guest = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            match connect(url, invite.clone(), Role::Guest, &guest).await {
                Ok(room) => break room,
                Err(error) if error.to_string().starts_with("The room is unavailable") => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("guest connection failed: {error}"),
            }
        }
    })
    .await
    .expect("connect guest to a private room");
    (host.await.unwrap().unwrap(), guest)
}

#[tokio::test(flavor = "multi_thread")]
async fn exchanges_manifests_over_a_real_peer_link_and_gates_input_on_mismatches() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/signal", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router(ServerConfig::default()))
            .await
            .unwrap()
    });

    let stock = manifest();
    let (mut host, mut guest) = pair(&url, stock.clone(), stock.clone()).await;
    assert_eq!(host.route, Route::Direct);
    assert_eq!(guest.peer_manifest, stock);
    let mut first = Rollback::start(
        start_state(),
        Seat::Host,
        1,
        1,
        host.take_game_socket().unwrap(),
    )
    .unwrap();
    let mut second = Rollback::start(
        start_state(),
        Seat::Guest,
        0,
        1,
        guest.take_game_socket().unwrap(),
    )
    .unwrap();
    let mut advanced = [0, 0];
    let mut next = [0, 0];
    let mut rewinds = 0;
    tokio::time::timeout(Duration::from_secs(8), async {
        for _ in 0..250 {
            for (id, peer) in [&mut first, &mut second].into_iter().enumerate() {
                // Briefly lag one peer so the other must correct predictions
                // even when the local WebRTC connection has sub-frame latency.
                if id == 1 && next[1] == 48 && next[0] < 52 {
                    continue;
                }
                if let Tick::Advanced {
                    confirmed,
                    frame,
                    rewound,
                } = peer.tick(action(next[id], id)).unwrap()
                {
                    advanced[id] = confirmed;
                    next[id] = frame;
                    rewinds += usize::from(rewound > 0);
                }
            }
            tokio::time::sleep(Duration::from_millis(4)).await;
            if advanced.into_iter().min().unwrap() > 120 {
                break;
            }
        }
    })
    .await
    .expect("advance over the WebRTC input channel");
    assert!(advanced.into_iter().min().unwrap() > 120, "{advanced:?}");
    assert!(rewinds > 0);
    // One input-delay frame at the start and neutral input after frame 95
    // leave both peers at the same resting position and button history.
    let mut reference = start_state();
    for frame in 0..120 {
        reference.advance(if frame >= 96 {
            [0, 0]
        } else if frame % 24 < 12 {
            [0x91, 0x42]
        } else {
            [0x48, 0xa8]
        });
    }
    assert_eq!(first.game(), &reference);
    assert_eq!(second.game(), &reference);
    host.close().await;
    guest.close().await;

    let mut balance = stock.clone();
    balance.patches.push(PatchIdentity {
        id: "SuperChrim/Th19Balance".to_owned(),
        contents: Fingerprint([2; 32]),
    });
    let (mut host, mut guest) = pair(&url, stock, balance.clone()).await;
    assert_eq!(host.peer_manifest, balance);
    assert!(matches!(
        &host.compatibility,
        Err(Mismatch::PatchOrder { .. })
    ));
    assert!(matches!(
        &guest.compatibility,
        Err(Mismatch::PatchOrder { .. })
    ));
    assert!(host.take_game_socket().is_none());
    assert!(guest.take_game_socket().is_none());
    host.close().await;
    guest.close().await;
    server.abort();
}
