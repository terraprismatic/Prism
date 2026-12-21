use std::{fs, path::Path};

use prism_netplay::compatibility::{Fingerprint, Manifest, Mismatch, PatchIdentity, identify};
use prism_netplay::installation::{Installation, Profile, profiles};

const V110C: &str = "8918fb39d511c9906ef769c6dd2761e7cb44ded5b7c4c1cd99c8992d12c078e9";
const V100A: &str = "70bd0434cd6e6c56a43844b26b59682acd45234f0e0d3ff17f56e4b3f059430d";

fn executable(value: &str) -> Fingerprint {
    Fingerprint(hex::decode(value).unwrap().try_into().unwrap())
}

fn sample() -> Manifest {
    Manifest {
        protocol: 1,
        simulation: 1,
        executable: executable(V110C),
        game_data: Fingerprint([1; 32]),
        patch_engine: None,
        patch_settings: Fingerprint([2; 32]),
        patches: vec![],
    }
}

#[test]
fn stock_v110c_cross_play_checks_archives_and_excludes_other_editions() {
    let standalone = sample();
    let mut steam = standalone.clone();
    steam.executable =
        executable("fe8b1584420d3c2cca08d66f3ab54d0b7a0b383f18a2eae5b3c9607f67405b72");
    assert_eq!(standalone.build_label(), "Standalone v1.10c");
    assert_eq!(steam.build_label(), "Steam v1.10c");
    for (local, peer) in [(&steam, &standalone), (&standalone, &steam)] {
        assert_eq!(local.compare(local), Ok(()));
        assert_eq!(local.compare(peer), Ok(()));
        let listing = prism_netplay::lobby::Listing::new("Peer".into(), peer, Default::default());
        assert!(listing.compatible(local));
        let mut changed = peer.clone();
        changed.game_data = Fingerprint([9; 32]);
        assert_eq!(local.compare(&changed), Err(Mismatch::GameData));
        assert!(!listing.compatible(&changed));
    }
    let mut large = standalone.clone();
    large.executable =
        executable("4d626a087a253ec65e4058d50b693b1fe4cd7c33a659bcf9d53324747f170f16");
    for stock in [&steam, &standalone] {
        assert_eq!(stock.compare(&large), Ok(()));
        assert_eq!(large.compare(stock), Ok(()));
        let mut altered = large.clone();
        altered.game_data = Fingerprint([2; 32]);
        assert_eq!(stock.compare(&altered), Err(Mismatch::GameData));
        altered = large.clone();
        altered.patch_engine = Some(Fingerprint([1; 32]));
        assert!(stock.compare(&altered).is_err());
        assert!(altered.compare(stock).is_err());
    }
    let mut unpacked = steam.clone();
    unpacked.executable =
        executable("804107d9033601f69c251a5e6e449bd88d9add36591129db394765295893bac6");
    assert!(matches!(
        steam.compare(&unpacked),
        Err(Mismatch::GameBuild { .. })
    ));
    steam.patch_engine = Some(Fingerprint([0; 32]));
    assert!(steam.compare(&standalone).is_err());
    assert!(standalone.compare(&steam).is_err());
}

#[test]
fn distinguishes_builds_stacks_and_patch_revisions() {
    let stock = sample();
    assert_eq!(identify(stock.executable).unwrap().version, "v1.10c");
    assert_eq!(identify(executable(V100A)).unwrap().version, "v1.00a");
    let mut peer = stock.clone();
    assert!(stock.compare(&peer).is_ok());
    peer.executable = executable(V100A);
    assert!(matches!(
        stock.compare(&peer),
        Err(Mismatch::GameBuild { .. })
    ));
    peer.executable = stock.executable;
    peer.patches.push(PatchIdentity {
        id: "SuperChrim/Th19Balance".to_owned(),
        contents: Fingerprint([3; 32]),
    });
    assert_eq!(peer.balance_label(), "Th19Balance");
    assert!(matches!(
        stock.compare(&peer),
        Err(Mismatch::PatchOrder { .. })
    ));
    let mut newer = peer.clone();
    newer.patches[0].contents = Fingerprint([4; 32]);
    assert_eq!(
        peer.compare(&newer),
        Err(Mismatch::PatchFiles("SuperChrim/Th19Balance".into()))
    );
    newer.patches[0].id.push_str("Test");
    assert_eq!(newer.balance_label(), "Th19BalanceTest");
    assert!(matches!(
        peer.compare(&newer),
        Err(Mismatch::PatchOrder { .. })
    ));
}

#[test]
fn staged_stock_game_launches_directly() {
    let source = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir().unwrap();
    fixture(source.path(), false);
    let staged = Installation::scan(source.path(), Profile::Stock)
        .unwrap()
        .stage(stage.path(), None)
        .unwrap();
    let command = staged.command();
    assert_eq!(command.get_program(), staged.path().join("th19.exe"));
    assert_eq!(command.get_current_dir(), Some(staged.path()));
    assert_eq!(command.get_args().len(), 0);
    assert!(!staged.path().join("thcrap").exists());
}

#[test]
fn compares_fingerprints_with_machine_specific_paths_removed() {
    let source = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let stage = tempfile::tempdir().unwrap();
    fixture(source.path(), false);
    fixture(other.path(), true);
    let profile = Profile::Thcrap("Balance".into());
    assert_eq!(
        profiles(source.path()).unwrap(),
        [Profile::Stock, profile.clone()]
    );
    let scan = Installation::scan(source.path(), profile.clone()).unwrap();
    let peer = Installation::scan(other.path(), profile.clone()).unwrap();
    assert_eq!(scan.manifest, peer.manifest);
    let staged = scan.stage(stage.path(), None).unwrap();
    let command = staged.command();
    let thcrap = staged.path().join("thcrap");
    assert_eq!(command.get_program(), thcrap.join("bin/thcrap_loader.exe"));
    assert_eq!(command.get_current_dir(), Some(thcrap.as_path()));
    assert!(command.get_args().eq(["Balance.js", "th19"]));
    assert!(!staged.path().join("d3d9.dll").exists());
    assert!(!staged.path().join("thcrap/bin/thcrap_update.dll").exists());
    assert!(staged.path().join("thcrap/config/Balance.js").exists());
    assert!(source.path().join("d3d9.dll").exists());
    assert!(source.path().join("thcrap/bin/thcrap_update.dll").exists());
    assert_eq!(
        Installation::scan(staged.path(), profile.clone())
            .unwrap()
            .manifest,
        scan.manifest
    );
    put(
        source.path(),
        "thcrap/repos/SuperChrim/Dependency/th19/tune.ecl",
        b"changed",
    );
    assert!(scan.stage(stage.path(), None).is_err());
    let changed = Installation::scan(source.path(), profile).unwrap();
    assert_ne!(changed.manifest.patches[0], peer.manifest.patches[0]);
    assert_eq!(changed.manifest.patches[1], peer.manifest.patches[1]);
}

#[test]
fn unrecognized_executable_cannot_pass_comparison() {
    let mut manifest = sample();
    manifest.executable = Fingerprint([0; 32]);
    assert_eq!(manifest.compare(&manifest), Err(Mismatch::UnknownBuild));
}

#[test]
fn missing_dependencies_are_rejected() {
    let source = tempfile::tempdir().unwrap();
    fixture(source.path(), false);
    put(
        source.path(),
        "thcrap/config/Balance.js",
        br#"{patches:[{archive:'repos/SuperChrim/Th19Balance/'}]}"#,
    );
    let result = Installation::scan(source.path(), Profile::Thcrap("Balance".into()));
    assert!(
        matches!(result, Err(error) if error.to_string().contains("requires SuperChrim/Dependency"))
    );
}

fn fixture(path: &Path, use_backslashes: bool) {
    for file in [
        "th19.exe",
        "th19.dat",
        "thbgm.dat",
        "d3d9.dll",
        "thcrap/bin/thcrap_loader.exe",
        "thcrap/bin/thcrap.dll",
        "thcrap/bin/thcrap_tsa.dll",
        "thcrap/bin/thcrap_update.dll",
    ] {
        put(path, file, file.as_bytes());
    }
    let profile = if use_backslashes {
        br#"{patches:[{archive:'repos\\SuperChrim\\Dependency\\'},{archive:'repos\\SuperChrim\\Th19Balance\\'}], console:true}"#.as_slice()
    } else {
        br#"{patches:[{archive:'repos/SuperChrim/Dependency/'},{archive:'repos/SuperChrim/Th19Balance/'}]}"#.as_slice()
    };
    put(path, "thcrap/config/Balance.js", profile);
    put(
        path,
        "thcrap/repos/SuperChrim/Dependency/patch.js",
        br#"{id:'Dependency'}"#,
    );
    put(
        path,
        "thcrap/repos/SuperChrim/Dependency/th19/tune.ecl",
        b"original",
    );
    put(
        path,
        "thcrap/repos/SuperChrim/Th19Balance/patch.js",
        br#"{id:'Th19Balance', dependencies:['Dependency']}"#,
    );
}

fn put(root: &Path, relative: &str, contents: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn peers_before_the_neutral_start_barrier_are_incompatible() {
    let mut current = sample();
    current.protocol = prism_netplay::compatibility::PROTOCOL_REVISION;
    let mut previous = current.clone();
    previous.protocol = 2;
    assert!(matches!(
        current.compare(&previous),
        Err(Mismatch::Protocol { .. })
    ));
}
