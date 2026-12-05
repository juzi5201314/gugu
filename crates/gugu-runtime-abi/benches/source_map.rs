//! 对真实镜像提取的 GUGUSRC2 表测量编解码、精确记录访问与 PC 查询。

use std::{env, fs, hint::black_box, time::Instant};

use gugu_runtime_abi::source_map::{SourceTable, encode};

fn measure(name: &str, operations: usize, mut operation: impl FnMut()) {
    let started = Instant::now();
    for _ in 0..operations {
        operation();
    }
    println!(
        "{name}: {:.1} ns/次",
        started.elapsed().as_nanos() as f64 / operations as f64
    );
}

fn main() {
    let path = env::args_os()
        .nth(1)
        .expect("参数：从真实镜像提取的 GUGUSRC2 文件路径");
    let bytes = fs::read(path).expect("读取源码位置表");
    let table = SourceTable::decode(&bytes).expect("校验源码位置表");
    let records: Vec<_> = table.records().collect();
    assert!(!records.is_empty(), "基准需要真实的非空源码位置表");
    assert_eq!(encode(&records).unwrap(), bytes, "真实产物重编码必须一致");
    println!(
        "{} 字节，{} 条逻辑记录，{} 个函数",
        bytes.len(),
        records.len(),
        table.function_count()
    );
    measure("编码与完整校验", 20, || {
        black_box(encode(black_box(&records)).unwrap());
    });
    measure("完整校验并借用表", 100, || {
        black_box(SourceTable::decode(black_box(&bytes)).unwrap());
    });
    // 按实际记录全集轮转，既访问长函数，也访问短函数，不挑选易命中的热块。
    let mut index = 0;
    measure("按记录编号查询", records.len() * 4, || {
        black_box(table.record(black_box(index as u32)));
        index = (index + 1) % records.len();
    });
    measure("按 PC 查询", records.len() * 4, || {
        let record = &records[index];
        black_box(table.lookup(black_box(record.function), black_box(record.pc_start)));
        index = (index + 1) % records.len();
    });
}
