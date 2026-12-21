//! Create a separate, optional standalone install. Never edit a game in place.
use super::*;
use prism_netplay::compatibility::Fingerprint;

fn edition(image: &[u8]) -> Option<&'static str> {
    identify(Fingerprint(Sha256::digest(image).into()))
        .filter(|build| build.version == "v1.10c")
        .map(|build| build.edition)
}

fn enable(image: &mut [u8]) -> Result<()> {
    if edition(image) != Some("Standalone") {
        return Err("The 4 GB option requires stock standalone TH19 v1.10c.".into());
    }
    prism_th19::layout::verify_image(image)?;
    // This exact executable has its PE file characteristics at 0x14e.
    image[0x14e] |= 0x20;
    if edition(image) != Some("Large Address Aware") {
        return Err("Unexpected 4 GB executable fingerprint.".into());
    }
    Ok(())
}

pub(super) fn create_copy(source: &Path, parent: &Path) -> Result<PathBuf> {
    let mut image = fs::read(source.join(GAME))?;
    enable(&mut image)?;
    let copy = tempfile::Builder::new()
        .prefix("TH19-4GB-")
        .tempdir_in(parent)?;
    for name in ["th19.dat", "thbgm.dat", "custom.exe"] {
        if name == "custom.exe" && !source.join(name).try_exists()? {
            continue;
        }
        fs::copy(source.join(name), copy.path().join(name))?;
    }
    fs::write(copy.path().join(GAME), image)?;
    Ok(copy.keep())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_images_before_writing_anything() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(GAME);
        fs::write(&file, b"MZ").unwrap();
        assert!(create_copy(dir.path(), dir.path()).is_err());
        assert_eq!(fs::read(file).unwrap(), b"MZ");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    #[ignore = "requires stock standalone v1.10c and space for a local room test copy"]
    fn prepare_large_address_room_test() {
        let source = PathBuf::from(env::var_os("PRISM_TEST_STANDALONE").unwrap());
        let parent = PathBuf::from(env::var_os("PRISM_TEST_COPIES").unwrap());
        let original = fs::read(source.join(GAME)).unwrap();
        let dir = create_copy(&source, &parent).unwrap();
        let patched = fs::read(dir.join(GAME)).unwrap();
        let mut expected = original.clone();
        expected[0x14e] |= 0x20;
        assert_eq!(patched, expected);
        assert_eq!(fs::read(source.join(GAME)).unwrap(), original);
        assert!(enable(&mut expected).is_err());
        assert_eq!(edition(&patched), Some("Large Address Aware"));
        let stock = Installation::scan(&source, Profile::Stock).unwrap();
        let large = Installation::scan(&dir, Profile::Stock).unwrap();
        stock.manifest.compare(&large.manifest).unwrap();
        large.manifest.compare(&stock.manifest).unwrap();
        println!("Room test copy in {}", dir.display());
    }
}
