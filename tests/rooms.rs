use std::time::Duration;

use prism_netplay::compatibility::{Fingerprint, Manifest, Mismatch, PatchIdentity};
use prism_netplay::rollback::{Buttons, Rollback, Seat, Simulation, Tick};
use prism_netplay::room_server::{ServerConfig, router};
use prism_netplay::rooms::{ConnectedRoom, Invite, Role, Route, connect};

#[derive(Default)]
struct TestState(u32);

impl Simulation for TestState {
    type Snapshot = u32;

    fn capture(&mut self) -> Result<(u32, u128), String> {
        Ok((self.0, self.0.into()))
    }

    fn restore(&mut self, state: &u32) -> Result<(), String> {
        self.0 = *state;
        Ok(())
    }

    fn step(&mut self, _frame: i32, [left, right]: [Buttons; 2]) -> Result<(), String> {
        self.0 = self.0.rotate_left(3) ^ (u32::from(left.bits()) << 16) ^ u32::from(right.bits());
        Ok(())
    }

    fn confirm_through(&mut self, _frame: i32) -> Result<(), String> {
        Ok(())
    }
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
        TestState::default(),
        Seat::Host,
        1,
        1,
        host.take_game_socket().unwrap(),
    )
    .unwrap();
    let mut second = Rollback::start(
        TestState::default(),
        Seat::Guest,
        0,
        1,
        guest.take_game_socket().unwrap(),
    )
    .unwrap();
    let mut advanced = [0, 0];
    tokio::time::timeout(Duration::from_secs(8), async {
        for tick in 0..250 {
            let left = Buttons::new((tick / 5) & 7);
            let right = Buttons::new((tick / 7) & 7);
            if let Tick::Advanced { confirmed, .. } = first.tick(left).unwrap() {
                advanced[0] = confirmed;
            }
            if let Tick::Advanced { confirmed, .. } = second.tick(right).unwrap() {
                advanced[1] = confirmed;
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
