//! 同一快照分别发布到本次构建和共享测试视图，不改写任何已经可见的 inode。
use std::{fs, io, path::Path};

pub(super) fn publish(
    out_dir: &Path,
    prebuilt_dir: &Path,
    name: &str,
    bytes: &[u8],
) -> io::Result<()> {
    // 两个目录可以在不同卷上；各自在目标目录内暂存，保证最终 rename 不跨卷。
    let out = tempfile::tempdir_in(out_dir)?;
    let prebuilt = tempfile::tempdir_in(prebuilt_dir)?;
    let own = out.path().join(name);
    let shared = prebuilt.path().join(name);
    fs::write(&own, bytes)?;
    // 只链接尚未发布的私有文件。并发构建即使替换了共享路径，也无法改变本次嵌入的内容。
    if fs::hard_link(&own, &shared).is_err() {
        fs::write(&shared, bytes)?;
    }
    fs::rename(shared, prebuilt_dir.join(name))?;
    fs::rename(own, out_dir.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn republishing_preserves_open_readers_and_other_builds() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        let name = "runtime.gbc";
        publish(first.path(), shared.path(), name, b"first snapshot").unwrap();
        let mut reader = fs::File::open(shared.path().join(name)).unwrap();

        publish(second.path(), shared.path(), name, b"second").unwrap();
        assert_eq!(fs::read(shared.path().join(name)).unwrap(), b"second");
        assert_eq!(
            fs::read(first.path().join(name)).unwrap(),
            b"first snapshot"
        );
        let mut snapshot = Vec::new();
        reader.read_to_end(&mut snapshot).unwrap();
        assert_eq!(snapshot, b"first snapshot");

        publish(second.path(), shared.path(), name, b"third").unwrap();
        assert_eq!(fs::read(second.path().join(name)).unwrap(), b"third");
        assert_eq!(fs::read(shared.path().join(name)).unwrap(), b"third");
        assert_eq!(fs::read_dir(shared.path()).unwrap().count(), 1);
    }

    #[test]
    fn failed_publication_keeps_previous_build_and_discards_staging() {
        let out = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        let name = "runtime.gbc";
        fs::write(out.path().join(name), b"previous").unwrap();
        fs::create_dir(shared.path().join(name)).unwrap();

        assert!(publish(out.path(), shared.path(), name, b"next").is_err());
        assert_eq!(fs::read(out.path().join(name)).unwrap(), b"previous");
        assert!(shared.path().join(name).is_dir());
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1);
        assert_eq!(fs::read_dir(shared.path()).unwrap().count(), 1);
    }
}
