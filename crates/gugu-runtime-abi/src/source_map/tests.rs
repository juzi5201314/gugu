use super::*;

fn record(function: u32, start: u32, end: u32, line: u32) -> SourceRecord<'static> {
    SourceRecord {
        function,
        pc_start: start,
        pc_end: end,
        path: "src/入口.gg",
        line,
        column: 1,
        flags: 0,
    }
}

#[test]
fn source_map_preserves_records_and_overlap_precedence() {
    let mut records = vec![record(2, 0, 1000, 1)];
    for i in 0..70 {
        let mut item = record(2, 10 + i * 3, 12 + i * 3, 100 - i);
        item.flags = i % 4;
        item.column = 1 + i;
        records.push(item);
    }
    records.insert(9, records[8]);
    records.push(record(900, 7, 9, 3));
    check_records(&records);
    let bytes = encode(&records).unwrap();
    let table = SourceTable::decode(&bytes).unwrap();
    assert_eq!(table.lookup(2, 900), Some((0, records[0])));
    assert_eq!(table.lookup(2, 1000), None);
    assert_eq!(table.lookup(3, 10), None);
    assert_eq!(table.lookup(1, 10), None);
    assert_eq!(table.record(records.len() as u32), None);
    for pc in 0..1001 {
        let expected = records
            .iter()
            .enumerate()
            .filter(|(_, r)| r.function == 2 && r.pc_start <= pc && pc < r.pc_end)
            .min_by_key(|(i, r)| (r.pc_end - r.pc_start, *i))
            .map(|(i, r)| (i as u32, *r));
        assert_eq!(table.lookup(2, pc), expected, "PC={pc}");
    }
}

#[test]
fn source_map_shares_locations_without_losing_record_identity() {
    let records: Vec<_> = (0..97).map(|i| record(0, i * 5, i * 5 + 5, 12)).collect();
    check_records(&records);
    let encoded = encode(&records).unwrap();
    assert!(
        encoded.len() < 400,
        "连续位置应共享字段且记录长度只占一个字节"
    );
    assert_eq!(encode(&records).unwrap(), encoded, "编码必须确定");
}

#[test]
fn source_map_handles_empty_tables_gaps_and_full_width_deltas() {
    let bytes = encode(&[]).unwrap();
    let table = SourceTable::decode(&bytes).unwrap();
    assert_eq!(table.record_count(), 0);
    assert_eq!(table.records().next(), None);
    assert_eq!(table.lookup(0, 0), None);
    assert_eq!(table.record(0), None);
    let mut records = vec![
        record(0, 0, u32::MAX, u32::MAX),
        record(0, 1, 2, 1),
        record(u32::MAX, u32::MAX - 1, u32::MAX, u32::MAX),
    ];
    records[1].path = "src/other.gg";
    records[1].column = u32::MAX;
    records[2].flags = 3;
    check_records(&records);
}

#[test]
fn source_map_keeps_first_record_for_equal_ranges_across_blocks() {
    let records: Vec<_> = (1..=70).map(|line| record(4, 20, 50, line)).collect();
    let bytes = encode(&records).unwrap();
    let table = SourceTable::decode(&bytes).unwrap();
    assert_eq!(table.lookup(4, 19), None);
    assert_eq!(table.lookup(4, 20), Some((0, records[0])));
    assert_eq!(table.lookup(4, 49), Some((0, records[0])));
    assert_eq!(table.lookup(4, 50), None);
    let mut iter = table.records();
    for expected in &records {
        assert_eq!(iter.next(), Some(*expected));
    }
    assert_eq!(iter.next(), None);
    assert_eq!(iter.next(), None);
}

#[test]
fn source_map_rejects_invalid_records() {
    for bad in [
        record(0, 1, 1, 1),
        record(0, 2, 1, 1),
        record(0, 1, 2, 0),
        SourceRecord {
            flags: 4,
            ..record(0, 0, 1, 1)
        },
        SourceRecord {
            column: 0,
            ..record(0, 0, 1, 1)
        },
    ] {
        assert!(encode(&[bad]).is_err());
    }
    assert!(encode(&[record(1, 0, 1, 1), record(0, 0, 1, 1)]).is_err());
}

#[test]
fn source_map_rejects_truncation_and_corrupt_indexes() {
    let bytes = encode(&[record(0, 0, 3, 1), record(0, 3, 8, 2)]).unwrap();
    for end in 0..bytes.len() {
        assert!(SourceTable::decode(&bytes[..end]).is_err(), "截断 {end}");
    }
    for at in [0, 8, 12, 16, 20, 24, 28, 36, 40, 44, 48, 52, 56, 60, 64, 68] {
        let mut bad = bytes.clone();
        bad[at] ^= 0xff;
        assert!(SourceTable::decode(&bad).is_err(), "损坏目录 {at}");
    }
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(SourceTable::decode(&trailing).is_err());
    let table = SourceTable::decode(&bytes).unwrap();
    let mut invalid_utf8 = bytes.clone();
    invalid_utf8[table.string_offset] = 0xff;
    assert!(SourceTable::decode(&invalid_utf8).is_err());
    let mut noncanonical = bytes.clone();
    noncanonical[table.data_offset] |= 0x80;
    noncanonical.insert(table.data_offset + 1, 0);
    assert!(SourceTable::decode(&noncanonical).is_err());
    let mut overflowing = bytes[..table.data_offset].to_vec();
    overflowing.extend_from_slice(&[0xff; 10]);
    assert!(SourceTable::decode(&overflowing).is_err());
}

fn check_records(records: &[SourceRecord<'_>]) {
    let bytes = encode(records).unwrap();
    let table = SourceTable::decode(&bytes).unwrap();
    assert_eq!(table.record_count() as usize, records.len());
    assert_eq!(table.records().collect::<Vec<_>>(), records);
    for (index, expected) in records.iter().enumerate() {
        assert_eq!(table.record(index as u32), Some(*expected));
    }
}
