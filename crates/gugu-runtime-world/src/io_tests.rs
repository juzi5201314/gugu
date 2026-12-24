use super::coroutine::CoroutineState;
use super::foreign::{AdmitOutcome, ForeignWorld, IoClass, PollerFamily};
use super::io::{
    Cursor, INVALID_DATA, INVALID_INPUT, IoError, IoErrors, IoWait, IoWaitResult, OTHER, ReadBytes,
    Scripted, SeekFrom, UNEXPECTED_EOF, WRITE_ZERO, admit_blocking, copy, fill_buffer, not_found,
    read_buffer, read_exact, read_to_string, write_all, write_buffer,
};
use super::text::{CowBytes, TextFault};

#[test]
fn cursor_reads_short_then_finishes_with_zero() {
    let mut cursor = Cursor::new(b"abcdef".to_vec());
    let mut first = [0; 4];
    assert_eq!(cursor.read(&mut first).expect("短读"), 4);
    assert_eq!(&first, b"abcd");
    let mut second = [0; 4];
    assert_eq!(cursor.read(&mut second).expect("读完"), 2);
    assert_eq!(&second[..2], b"ef");
    assert_eq!(cursor.read(&mut second).expect("EOF"), 0);
}

#[test]
fn read_exact_keeps_prefix_when_eof_arrives_early() {
    let mut reader = Scripted::new(vec![Ok(b"ab".to_vec()), Ok(Vec::new())], Vec::new());
    let mut destination = [0; 4];
    let error = read_exact(&mut reader, &mut destination).expect_err("中途 EOF");
    assert_eq!(error.kind_code(), UNEXPECTED_EOF);
    assert_eq!(&destination[..2], b"ab");
}

#[test]
fn write_all_turns_zero_into_write_zero_and_skips_empty_input() {
    let mut writer = Scripted::new(Vec::new(), vec![Ok(0)]);
    let error = write_all(&mut writer, b"ab").expect_err("零写");
    assert_eq!(error.kind_code(), WRITE_ZERO);
    assert_eq!(writer.writes_done(), 1);
    let mut idle = Scripted::new(Vec::new(), Vec::new());
    write_all(&mut idle, b"").expect("空输入");
    assert_eq!(idle.writes_done(), 0);
}

#[test]
fn copy_accumulates_short_writes() {
    let mut reader = Cursor::new(b"abcd".to_vec());
    let mut writer = Scripted::new(Vec::new(), vec![Ok(1), Ok(1), Ok(2)]);
    assert_eq!(copy(&mut reader, &mut writer).expect("复制"), 4);
    assert_eq!(writer.writes_done(), 3);
}

#[test]
fn read_to_string_rejects_invalid_utf8() {
    let mut reader = Cursor::new(vec![0xFF]);
    let error = read_to_string(&mut reader).expect_err("非法 UTF-8");
    assert_eq!(error.kind_code(), INVALID_DATA);
}

#[test]
fn io_error_kind_preserves_source_free_errors() {
    let errors = IoErrors::new();
    for tag in 0..OTHER {
        let bare = IoError::bare(tag);
        assert_eq!(errors.kind(bare), bare);
        assert_eq!(errors.source(bare), None);
    }
    let other = IoError::other(4242);
    assert_eq!(errors.kind(other), other);
    assert_eq!(other.message(), "Other");
    assert_eq!(errors.source(other), None);
}

#[test]
fn io_error_kind_only_removes_current_source() {
    let mut errors = IoErrors::new();
    let root = IoError::bare(WRITE_ZERO);
    let eof = IoError::bare(UNEXPECTED_EOF);
    let first = errors.with_source(root, eof);
    assert_eq!(errors.source(first), Some(eof));
    assert_eq!(errors.kind(first), IoError::other(i32::from(WRITE_ZERO)));
    assert_eq!(errors.source(first), Some(eof));
    assert_eq!(errors.kind(root), root);
}

#[test]
fn io_error_with_source_records_receiver_variant_tag() {
    let mut errors = IoErrors::new();
    let root = IoError::bare(WRITE_ZERO);
    let first = errors.with_source(root, IoError::bare(UNEXPECTED_EOF));
    let second = errors.with_source(first, root);
    assert_eq!(errors.source(second), Some(root));
    assert_eq!(second.kind_code(), OTHER);
    assert_eq!(second.code(), i32::from(OTHER));
    assert_eq!(errors.kind(second), IoError::other(i32::from(OTHER)));
    let custom = errors.with_source(IoError::other(4242), root);
    assert_eq!(custom.code(), i32::from(OTHER));
}

#[test]
fn io_error_with_source_accepts_distinct_bare_variant() {
    let mut errors = IoErrors::new();
    let root = IoError::bare(WRITE_ZERO);
    let first = errors.with_source(root, IoError::bare(UNEXPECTED_EOF));
    let second = errors.with_source(first, root);
    let next = errors.with_source(second, root);
    assert_eq!(next.kind_code(), OTHER);
    assert_eq!(errors.source(next), Some(root));
}

#[test]
fn io_error_with_source_rejects_matching_variant_in_cause_chain() {
    let mut errors = IoErrors::new();
    let eof = IoError::bare(UNEXPECTED_EOF);
    let first = errors.with_source(IoError::bare(WRITE_ZERO), eof);
    let invalid = IoError::bare(INVALID_INPUT);
    assert_eq!(errors.with_source(eof, first), invalid);
    assert_eq!(errors.with_source(IoError::other(4242), first), invalid);
    assert_eq!(errors.source(first), Some(eof));
}

#[test]
fn io_error_with_source_limits_supplied_cause_to_eight_nodes() {
    let mut errors = IoErrors::new();
    let leaf = not_found();
    let base = IoError::bare(INVALID_DATA);
    let mut current = leaf;
    for _ in 0..8 {
        let next = errors.with_source(base, current);
        assert_eq!(next.kind_code(), OTHER);
        assert_eq!(next.code(), i32::from(INVALID_DATA));
        assert_eq!(errors.source(next), Some(current));
        current = next;
    }
    assert_eq!(
        errors.with_source(base, current),
        IoError::bare(INVALID_INPUT)
    );
    for _ in 0..8 {
        current = errors.source(current).expect("直接来源");
    }
    assert_eq!(current, leaf);
    assert_eq!(errors.source(leaf), None);
}

#[test]
fn negative_read_buffer_is_a_text_fault() {
    let mut reader = Cursor::new(b"ab".to_vec());
    let mut buffer = CowBytes::new();
    assert_eq!(
        read_buffer(&mut buffer, -1, &mut reader),
        Err(TextFault::Negative)
    );
}

#[test]
fn cursor_seek_rejects_negative_underflow_and_reads_zero_past_end() {
    let mut cursor = Cursor::new(b"ab".to_vec());
    assert!(cursor.seek(SeekFrom::End(-3)).is_err());
    assert_eq!(cursor.seek(SeekFrom::Start(4)).expect("越过尾部"), 4);
    let mut destination = [0; 1];
    assert_eq!(cursor.read(&mut destination).expect("空洞"), 0);
}

#[test]
fn wait_submits_close_cancel_and_timeout_once() {
    let mut closed = IoWait::new(10, Some(10), true, true);
    closed.grant_credit();
    assert_eq!(closed.poll(4, false), IoWaitResult::Closed);
    assert_eq!(closed.poll(4, false), IoWaitResult::Closed);
    let mut cancelled = IoWait::new(10, Some(10), true, false);
    cancelled.grant_credit();
    assert_eq!(cancelled.poll(4, false), IoWaitResult::Cancelled);
    let mut timed = IoWait::new(10, Some(10), false, false);
    timed.grant_credit();
    assert_eq!(timed.poll(4, false), IoWaitResult::TimedOut);
}

#[test]
fn fill_and_write_buffer_cover_zero_and_prefix() {
    let mut reader = Cursor::new(b"abcdef".to_vec());
    assert!(fill_buffer(&mut reader, 0).expect("空").is_empty());
    assert_eq!(reader.position(), 0);
    let filled = fill_buffer(&mut reader, 3).expect("前缀");
    assert_eq!(filled, b"abc");
    let mut source = CowBytes::new();
    source.extend_from_slice(b"xyz");
    let mut writer = Scripted::new(Vec::new(), vec![Ok(1)]);
    assert_eq!(write_buffer(&mut writer, &mut source).expect("一次写"), 1);
}

#[test]
fn blocking_admission_waits_without_credit_and_regular_files_stay_off_poller() {
    let mut world = ForeignWorld::new(2).expect("世界");
    let waiting = world.spawn_running().expect("等待者");
    assert_eq!(
        admit_blocking(&mut world, waiting, false).expect("无额度"),
        AdmitOutcome::Waiting
    );
    assert_eq!(
        world.lifecycle(waiting).expect("等待"),
        CoroutineState::Waiting
    );
    let ready = world.spawn_running().expect("就绪者");
    assert!(matches!(
        admit_blocking(&mut world, ready, true).expect("有额度"),
        AdmitOutcome::Attached { .. }
    ));
    let error = world
        .submit(PollerFamily::Linux, IoClass::RegularFile, 1)
        .expect_err("文件不进 poller");
    assert!(error.to_string().contains("BlockingBridge"));
}
