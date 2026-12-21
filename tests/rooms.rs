use std::time::Duration;

use prism_netplay::compatibility::{Fingerprint, Manifest, Mismatch, PatchIdentity};
use prism_netplay::rollback::{Buttons, Rollback, Seat, Tick};
use prism_netplay::room_server::{ServerConfig, router};
use prism_netplay::rooms::{ConnectedRoom, Invite, Role, Route, connect};
use prism_netplay::th19_replay::initial;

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
        protocol: prism_netplay::compatibility::PROTOCOL_REVISION,
        simulation: prism_netplay::compatibility::SIMULATION_REVISION,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "uses the public pairing service and STUN"]
async fn private_code_connects_stock_editions() -> prism_netplay::trial::Result<()> {
    use prism_netplay::pairing::{self, Progress};
    use std::future::pending;
    let a = manifest();
    let mut b = a.clone();
    b.executable = Fingerprint(
        hex::decode("fe8b1584420d3c2cca08d66f3ab54d0b7a0b383f18a2eae5b3c9607f67405b72")?
            .try_into()
            .unwrap(),
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let host = pairing::connect(
        &a,
        None,
        |p| match p {
            Progress::Code(c) => tx.send(c).unwrap(),
            Progress::Stage(s) => println!("Host {s}"),
        },
        pending(),
    );
    let guest = async {
        let c = rx.recv().await.unwrap();
        pairing::connect(
            &b,
            Some(&c),
            |p| {
                if let Progress::Stage(s) = p {
                    println!("Guest {s}")
                }
            },
            pending(),
        )
        .await
    };
    let (mut h, mut g) = tokio::try_join!(host, guest)?;
    h.compatibility.clone()?;
    g.compatibility.clone()?;
    use prism_netplay::trial::Trial;
    use prism_th19::bridge::{Pick, ROUND_LIMIT};
    let (host, guest) = tokio::try_join!(
        Trial::prepare(
            &mut h,
            Role::Host,
            [1; 32],
            None,
            ROUND_LIMIT,
            true,
            Pick::DEFAULTS[0]
        ),
        Trial::prepare(
            &mut g,
            Role::Guest,
            [1; 32],
            None,
            ROUND_LIMIT,
            true,
            Pick::DEFAULTS[1]
        )
    )?;
    assert_eq!(host.match_id, guest.match_id);
    assert_eq!(host.picks, Pick::DEFAULTS);
    assert_eq!(host.picks, guest.picks);
    assert!(host.auto && guest.auto);
    assert_eq!(host.delay, guest.delay);
    assert_eq!(host.host_ping_us, guest.host_ping_us);
    h.close().await;
    g.close().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rematches_with_delayed_answers_deliver_first_and_last_messages() {
    use prism_netplay::lobby::RoomPlan;
    use prism_netplay::rooms::{Invitation, direct};
    use prism_th19::versus::MatchCheck;
    use tokio::sync::oneshot;
    use tokio::time::{sleep, timeout};

    let install = manifest();
    for delay in [0, 60, 130, 0, 200, 10] {
        let (offer, read_offer) = oneshot::channel();
        let (answer, read_answer) = oneshot::channel();
        let (forward, delayed) = oneshot::channel();
        let invite = Invite::generate();
        let host = direct(
            RoomPlan::private(Role::Host, invite.clone()),
            &install,
            Invitation {
                outgoing: offer,
                incoming: delayed,
            },
            None,
        );
        let guest = direct(
            RoomPlan::private(Role::Guest, invite),
            &install,
            Invitation {
                outgoing: answer,
                incoming: read_offer,
            },
            None,
        );
        let relay = async {
            let answer = read_answer.await.unwrap();
            sleep(Duration::from_millis(delay)).await;
            forward.send(answer).unwrap();
        };
        timeout(Duration::from_secs(8), async {
            let (host, guest, ()) = tokio::join!(host, guest, relay);
            let (mut host, guest) = (host.unwrap(), guest.unwrap());
            assert!(host.compatibility.is_ok() && guest.compatibility.is_ok());
            guest.share_check(MatchCheck::Verified).await.unwrap();
            guest.close().await;
            assert_eq!(host.peer_check().await.unwrap(), MatchCheck::Verified);
            host.close().await;
        })
        .await
        .expect("rematch stalled");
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
        initial(),
        Seat::Host,
        1,
        1,
        host.take_game_socket().unwrap(),
    )
    .unwrap();
    let mut second = Rollback::start(
        initial(),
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
    let mut reference = initial();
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

#[tokio::test(flavor = "multi_thread")]
async fn directory_hides_private_full_and_cancelled_rooms_and_pins_rules() {
    use prism_netplay::lobby::{Listing, RoomPlan};
    use prism_netplay::rooms::{browse, open};
    use prism_th19::versus::Rules;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/signal", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router(ServerConfig::default()))
            .await
            .unwrap()
    });
    let stock = manifest();
    let rules = Rules {
        lives: [5, 1],
        barriers: [0, 3],
        minutes: 10,
        wins: 3,
        ..Rules::default()
    };
    let listing = Listing::new("Mystia".into(), &stock, rules);
    let mut other = stock.clone();
    other.patches.push(PatchIdentity {
        id: "SuperChrim/Th19Balance".into(),
        contents: Fingerprint([3; 32]),
    });
    assert!(!listing.compatible(&other));
    other = stock.clone();
    other.executable = Fingerprint([5; 32]);
    assert!(!listing.compatible(&other));
    let host = |public: bool| {
        let plan = RoomPlan {
            role: Role::Host,
            invite: if public {
                Invite::generate()
            } else {
                Invite::parse("  Red moon ").unwrap()
            },
            name: listing.name.clone(),
            rules,
            public: public.then_some(listing.clone()),
        };
        let url = url.clone();
        let stock = stock.clone();
        let (stop, rx) = tokio::sync::oneshot::channel();
        (
            stop,
            tokio::spawn(async move {
                open(&url, plan, &stock, async {
                    let _ = rx.await;
                })
                .await
            }),
        )
    };
    let url_ref = &url;
    let wait_for = |size| async move {
        let url = url_ref;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let entries = browse(url).await.unwrap();
                if entries.len() == size {
                    break entries;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap()
    };
    let (_private_stop, private) = host(false);
    let (cancel, first) = host(true);
    let (_keep, second) = host(true);
    let entries = wait_for(2).await;
    assert!(entries.iter().all(|e| e.listing == listing));
    cancel.send(()).unwrap();
    assert!(first.await.unwrap().is_err());
    let entry = wait_for(1).await.pop().unwrap();
    let mut plan = RoomPlan {
        role: Role::Guest,
        invite: Invite::parse(&entry.code).unwrap(),
        name: "Yukari".into(),
        rules,
        public: Some(entry.listing),
    };
    plan.rules.wins = 1;
    plan.public.as_mut().unwrap().rules = plan.rules;
    assert!(
        open(&url, plan.clone(), &stock, std::future::pending())
            .await
            .is_err()
    );
    assert_eq!(browse(&url).await.unwrap().len(), 1);
    plan.rules = rules;
    plan.public = Some(listing);
    let mut guest = open(&url, plan, &stock, std::future::pending())
        .await
        .unwrap();
    let mut public = second.await.unwrap().unwrap();
    assert_eq!(guest.rules, rules);
    assert_eq!(public.rules, rules);
    assert_eq!(public.peer_name, "Yukari");
    assert!(guest.ping > Duration::ZERO);
    wait_for(0).await;
    use prism_th19::versus::MatchCheck;
    guest.share_check(MatchCheck::Locked).await.unwrap();
    assert_eq!(public.peer_check().await.unwrap(), MatchCheck::Locked);
    public.share_check(MatchCheck::Verified).await.unwrap();
    assert_eq!(guest.peer_check().await.unwrap(), MatchCheck::Verified);
    let (set_delay, rx) = tokio::sync::watch::channel(None);
    let (send, mut read) = tokio::sync::mpsc::unbounded_channel();
    let publish = |id: usize| {
        let tx = send.clone();
        move |m| {
            let _ = tx.send((id, m));
        }
    };
    let a = prism_netplay::link_test::run(
        public.take_game_socket().unwrap(),
        Role::Host,
        0,
        rx.clone(),
        publish(0),
    );
    let b = prism_netplay::link_test::run(
        guest.take_game_socket().unwrap(),
        Role::Guest,
        0,
        rx,
        publish(1),
    );
    let verify = async {
        for delay in [0, 9] {
            let mut hz = [0.0; 2];
            while hz.contains(&0.0) {
                let (id, stats) = read.recv().await.unwrap();
                if stats.delay == delay {
                    hz[id] = stats.hz;
                    assert!(stats.hz > 30.0, "{stats:?}");
                    println!("Peer {id}: {stats:?}");
                }
            }
            set_delay.send(Some(9)).unwrap();
        }
    };
    tokio::select! {
        r=a=>panic!("Host test stopped: {r:?}"),
        r=b=>panic!("Guest test stopped: {r:?}"),
        _=tokio::time::sleep(Duration::from_secs(10))=>panic!("No telemetry"),
        _=verify=>{}
    }
    guest.close().await;
    public.close().await;
    let guest = connect(
        &url,
        Invite::parse("red Moon").unwrap(),
        Role::Guest,
        &stock,
    )
    .await
    .unwrap();
    let private = private.await.unwrap().unwrap();
    assert_eq!(guest.rules, rules);
    assert_eq!(guest.peer_name, "Mystia");
    guest.close().await;
    private.close().await;
    server.abort();
}

/// Optional real-time stress test. Hold received WebRTC packets for
/// additional ticks. The first hop adds real scheduling jitter.
/// Run both ticks in one executor turn. Otherwise peer B can receive A's
/// current input during that same tick and systematically see one less frame.
#[tokio::test]
#[ignore = "paced two-peer WebRTC benchmark"]
async fn paced_rollback() {
    let _timer = prism_netplay::link_test::FrameTimer::request();
    use ggrs::{Message, NonBlockingSocket};
    use std::collections::VecDeque;
    use std::time::Instant;
    struct Buffered {
        socket: prism_netplay::rooms::RoomSocket,
        pending: VecDeque<(usize, Message, usize)>,
        tick: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        hold: usize,
    }
    impl NonBlockingSocket<usize> for Buffered {
        fn send_to(&mut self, msg: &Message, to: &usize) {
            self.socket.send_to(msg, to);
        }
        fn receive_all_messages(&mut self) -> Vec<(usize, Message)> {
            let tick = self.tick.load(std::sync::atomic::Ordering::Relaxed);
            for (from, msg) in self.socket.receive_all_messages() {
                self.pending.push_back((tick + self.hold, msg, from));
            }
            let mut ready = Vec::new();
            while self.pending.front().is_some_and(|p| p.0 <= tick) {
                let (_, msg, from) = self.pending.pop_front().unwrap();
                ready.push((from, msg));
            }
            ready
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/signal", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router(ServerConfig::default()))
            .await
            .unwrap()
    });
    for depth in 4..=7 {
        let (mut host, mut guest) = pair(&url, manifest(), manifest()).await;
        let tick = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let socket = |r: &mut ConnectedRoom| Buffered {
            socket: r.take_game_socket().unwrap(),
            pending: VecDeque::new(),
            tick: tick.clone(),
            hold: depth - 1,
        };
        let mut peers = [
            Rollback::start(initial(), Seat::Host, 1, 0, socket(&mut host)).unwrap(),
            Rollback::start(initial(), Seat::Guest, 0, 0, socket(&mut guest)).unwrap(),
        ];
        let mut clock = tokio::time::interval(Duration::from_secs_f64(1. / 60.));
        let mut start: Option<(Instant, [usize; 2])> = None;
        let mut frames = [0usize; 2];
        let mut rewinds = [0; 2];
        let mut peak = [0; 2];
        let mut waits = [0; 2];
        let mut samples = 0;
        for t in 0..700 {
            clock.tick().await;
            tick.store(t, std::sync::atomic::Ordering::Relaxed);
            // Align the simulation clocks before measuring. Peer handshakes
            // can finish a tick apart even with identical network conditions.
            let earliest = frames[0].min(frames[1]);
            for (id, peer) in peers.iter_mut().enumerate() {
                if start.is_none() && frames[id] > earliest {
                    continue;
                }
                let input = if (frames[id] + id).is_multiple_of(2) {
                    Buttons::SHOT | Buttons::LEFT
                } else {
                    Buttons::FOCUS | Buttons::RIGHT
                };
                match peer.tick(Buttons::new(input)).unwrap() {
                    Tick::Advanced { frame, rewound, .. } => {
                        frames[id] = frame as usize;
                        if start.is_some() {
                            rewinds[id] += usize::from(usize::from(rewound) >= depth);
                            peak[id] = peak[id].max(rewound);
                        }
                    }
                    Tick::Waiting { .. } if start.is_some() => waits[id] += 1,
                    _ => {}
                }
            }
            if let Some((when, initial)) = start {
                samples += 1;
                if samples == 240 {
                    let elapsed = Instant::now().duration_since(when).as_secs_f64();
                    let hz = [0, 1].map(|i| (frames[i] - initial[i]) as f64 / elapsed);
                    println!(
                        "depth {depth} Hz {hz:?} corrections at depth or deeper {rewinds:?} peaks {peak:?} waits {waits:?}"
                    );
                    assert!(hz.iter().all(|rate| *rate > 59.0));
                    assert!(rewinds.iter().all(|count| *count >= 228));
                    break;
                }
            } else if frames.iter().all(|f| *f >= 20) {
                start = Some((Instant::now(), frames));
            }
        }
        assert_eq!(samples, 240);
        host.close().await;
        guest.close().await;
    }
    server.abort();
}
