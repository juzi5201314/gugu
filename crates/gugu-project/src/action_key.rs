use gugu_base::hash::hash_domain;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// 影响编译 action 身份的完整输入集合。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ActionInputs {
    compiler_identity: Vec<u8>,
    host: String,
    target: String,
    target_kind: String,
    harness: bool,
    instrumentation: BTreeSet<String>,
    features: BTreeSet<String>,
    lock_graph: Vec<u8>,
    source_inputs: BTreeMap<String, [u8; 32]>,
    embedded_files: BTreeMap<String, [u8; 32]>,
    macro_inputs: BTreeMap<String, [u8; 32]>,
    macro_budget: Vec<u8>,
    comptime_registry: Vec<u8>,
    type_universe: Vec<u8>,
    late_constants: Vec<u8>,
    analysis_policy: Vec<u8>,
    analysis_world: [u8; 32],
    generic_gir: [u8; 32],
    lir: [u8; 32],
    runtime_raw: [u8; 32],
    runtime_artifact: [u8; 32],
    target_descriptor: [u8; 32],
    backend_encoder: [u8; 32],
    backend_fragments: [u8; 32],
    runtime_glues: Vec<u8>,
    query_registry: [u8; 32],
    optimization_policy: Vec<u8>,
    public_summaries: BTreeMap<String, [u8; 32]>,
    build_inputs: BTreeMap<String, [u8; 32]>,
    build_outputs: BTreeMap<String, [u8; 32]>,
    cfg: BTreeMap<String, String>,
    native_link_metadata: Vec<u8>,
}

impl ActionInputs {
    /// 创建包含 compiler identity、宿主、目标和 target 种类的输入集合。
    pub fn new(
        compiler_identity: impl AsRef<[u8]>,
        host: impl Into<String>,
        target: impl Into<String>,
        target_kind: impl Into<String>,
    ) -> Self {
        Self {
            compiler_identity: compiler_identity.as_ref().to_vec(),
            host: host.into(),
            target: target.into(),
            target_kind: target_kind.into(),
            ..Self::default()
        }
    }

    /// 设置是否使用测试/benchmark harness。
    pub fn set_harness(&mut self, harness: bool) {
        self.harness = harness;
    }

    /// 加入插桩模式。
    pub fn add_instrumentation(&mut self, mode: impl Into<String>) {
        self.instrumentation.insert(mode.into());
    }

    /// 加入 feature 名。
    pub fn add_feature(&mut self, feature: impl Into<String>) {
        self.features.insert(feature.into());
    }

    /// 设置规范锁图字节。
    pub fn set_lock_graph(&mut self, lock_graph: impl AsRef<[u8]>) {
        self.lock_graph = lock_graph.as_ref().to_vec();
    }

    /// 加入源码输入；路径必须是 package-relative 逻辑路径。
    pub fn add_source(&mut self, path: impl Into<String>, bytes: impl AsRef<[u8]>) {
        self.source_inputs
            .insert(path.into(), input_digest(bytes.as_ref()));
    }

    /// 加入 `embed_file` 输入。
    pub fn add_embedded_file(&mut self, path: impl Into<String>, bytes: impl AsRef<[u8]>) {
        self.embedded_files
            .insert(path.into(), input_digest(bytes.as_ref()));
    }

    /// 加入源码宏输入或生成文本。
    pub fn add_macro_input(&mut self, key: impl Into<String>, bytes: impl AsRef<[u8]>) {
        self.macro_inputs
            .insert(key.into(), input_digest(bytes.as_ref()));
    }

    /// 设置宏预算属性的规范编码。
    pub fn set_macro_budget(&mut self, bytes: impl AsRef<[u8]>) {
        self.macro_budget = bytes.as_ref().to_vec();
    }

    /// 设置 comptime capability registry 摘要。
    pub fn set_comptime_registry(&mut self, bytes: impl AsRef<[u8]>) {
        self.comptime_registry = bytes.as_ref().to_vec();
    }

    /// 设置冻结 type universe 摘要。
    pub fn set_type_universe(&mut self, bytes: impl AsRef<[u8]>) {
        self.type_universe = bytes.as_ref().to_vec();
    }

    /// 设置本 action 实际消费的 late constant 摘要。
    pub fn set_late_constants(&mut self, bytes: impl AsRef<[u8]>) {
        self.late_constants = bytes.as_ref().to_vec();
    }

    /// 加入跨 package 公共分析摘要对象。
    pub fn add_public_summary(&mut self, key: impl Into<String>, bytes: impl AsRef<[u8]>) {
        self.public_summaries
            .insert(key.into(), input_digest(bytes.as_ref()));
    }

    /// 加入 build.gg 声明的直接输入。
    pub fn add_build_input(&mut self, key: impl Into<String>, bytes: impl AsRef<[u8]>) {
        self.build_inputs
            .insert(key.into(), input_digest(bytes.as_ref()));
    }

    /// 加入 build.gg 产生的输出内容。
    pub fn add_build_output(&mut self, key: impl Into<String>, bytes: impl AsRef<[u8]>) {
        self.build_outputs
            .insert(key.into(), input_digest(bytes.as_ref()));
    }

    /// 加入一个 cfg 键值。
    pub fn set_cfg(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.cfg.insert(key.into(), value.into());
    }

    /// 设置 native link metadata 的规范编码。
    pub fn set_native_link_metadata(&mut self, bytes: impl AsRef<[u8]>) {
        self.native_link_metadata = bytes.as_ref().to_vec();
    }

    /// 设置 AbstractAnalysis 策略规范字节。
    pub fn set_analysis_policy(&mut self, bytes: impl AsRef<[u8]>) {
        self.analysis_policy = bytes.as_ref().to_vec();
    }

    /// 设置 whole-program 分析 world 输入指纹。
    pub fn set_analysis_world(&mut self, fingerprint: [u8; 32]) {
        self.analysis_world = fingerprint;
    }

    /// 设置 generic GIR 世界指纹。
    pub fn set_generic_gir(&mut self, fingerprint: [u8; 32]) {
        self.generic_gir = fingerprint;
    }

    /// 设置已通过结构 verifier 的 LIR 世界指纹。
    pub fn set_lir(&mut self, fingerprint: [u8; 32]) {
        self.lir = fingerprint;
    }

    /// 设置 runtime raw 平面契约指纹。
    pub fn set_runtime_raw(&mut self, fingerprint: [u8; 32]) {
        self.runtime_raw = fingerprint;
    }

    /// 设置嵌入 runtime artifact manifest 摘要。
    pub fn set_runtime_artifact(&mut self, fingerprint: [u8; 32]) {
        self.runtime_artifact = fingerprint;
    }

    /// 设置目标描述符指纹。
    pub fn set_target_descriptor(&mut self, fingerprint: [u8; 32]) {
        self.target_descriptor = fingerprint;
    }

    /// 设置 x64 encoder 契约指纹。
    pub fn set_backend_encoder(&mut self, fingerprint: [u8; 32]) {
        self.backend_encoder = fingerprint;
    }

    /// 设置机器码片段世界指纹。
    pub fn set_backend_fragments(&mut self, fingerprint: [u8; 32]) {
        self.backend_fragments = fingerprint;
    }

    /// 设置 runtime glue 绑定表摘要；绑定实例、片段归属或 glue 集合变化都会使 action 失效。
    pub fn set_runtime_glues(&mut self, summary: impl AsRef<[u8]>) {
        self.runtime_glues = summary.as_ref().to_vec();
    }

    /// 设置 query registry 的登记指纹；新增 query kind 时旧 action record 因此失效。
    pub fn set_query_registry(&mut self, fingerprint: [u8; 32]) {
        self.query_registry = fingerprint;
    }

    /// 设置固定优化管线与 poll 预算的规范编码。
    pub fn set_optimization_policy(&mut self, bytes: impl AsRef<[u8]>) {
        self.optimization_policy = bytes.as_ref().to_vec();
    }

    /// 计算域隔离的 BLAKE3 action key。
    pub fn key(&self) -> ActionKey {
        let mut canonical = Vec::new();
        encode_bytes(&mut canonical, &self.compiler_identity);
        encode_string(&mut canonical, &self.host);
        encode_string(&mut canonical, &self.target);
        encode_string(&mut canonical, &self.target_kind);
        canonical.push(u8::from(self.harness));
        encode_strings(&mut canonical, &self.instrumentation);
        encode_strings(&mut canonical, &self.features);
        encode_bytes(&mut canonical, &self.lock_graph);
        encode_digest_map(&mut canonical, &self.source_inputs);
        encode_digest_map(&mut canonical, &self.embedded_files);
        encode_digest_map(&mut canonical, &self.macro_inputs);
        encode_bytes(&mut canonical, &self.macro_budget);
        encode_bytes(&mut canonical, &self.comptime_registry);
        encode_bytes(&mut canonical, &self.type_universe);
        encode_bytes(&mut canonical, &self.late_constants);
        encode_bytes(&mut canonical, &self.analysis_policy);
        encode_bytes(&mut canonical, &self.analysis_world);
        encode_bytes(&mut canonical, &self.generic_gir);
        encode_bytes(&mut canonical, &self.lir);
        encode_bytes(&mut canonical, &self.runtime_raw);
        encode_bytes(&mut canonical, &self.runtime_artifact);
        encode_bytes(&mut canonical, &self.target_descriptor);
        encode_bytes(&mut canonical, &self.backend_encoder);
        encode_bytes(&mut canonical, &self.backend_fragments);
        encode_bytes(&mut canonical, &self.runtime_glues);
        encode_bytes(&mut canonical, &self.query_registry);
        encode_bytes(&mut canonical, &self.optimization_policy);
        encode_digest_map(&mut canonical, &self.public_summaries);
        encode_digest_map(&mut canonical, &self.build_inputs);
        encode_digest_map(&mut canonical, &self.build_outputs);
        encode_string_map(&mut canonical, &self.cfg);
        encode_bytes(&mut canonical, &self.native_link_metadata);
        ActionKey(hash_domain("gugu-action-v1", &canonical))
    }
}

/// 编译 action 的 32 字节内容身份。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ActionKey([u8; 32]);

impl ActionKey {
    /// 返回原始摘要字节。
    pub fn bytes(self) -> [u8; 32] {
        self.0
    }

    /// 返回小写十六进制身份。
    pub fn hex(self) -> String {
        hex_encode(&self.0)
    }
}

fn input_digest(bytes: &[u8]) -> [u8; 32] {
    hash_domain("gugu-input-v1", bytes)
}

fn encode_bytes(output: &mut Vec<u8>, bytes: &[u8]) {
    output.extend_from_slice(&input_length_prefix(bytes.len()));
    output.extend_from_slice(bytes);
}

fn input_length_prefix(len: usize) -> [u8; 8] {
    u64::try_from(len)
        .expect("input length fits u64")
        .to_le_bytes()
}

fn encode_string(output: &mut Vec<u8>, value: &str) {
    encode_bytes(output, value.as_bytes());
}

fn encode_strings(output: &mut Vec<u8>, values: &BTreeSet<String>) {
    output.extend_from_slice(
        &u64::try_from(values.len())
            .expect("set length fits u64")
            .to_le_bytes(),
    );
    let mut keys = values.iter().collect::<Vec<_>>();
    keys.sort_by(|left, right| compare_encoded_keys(left, right));
    for value in keys {
        encode_string(output, value);
    }
}

fn encode_digest_map(output: &mut Vec<u8>, values: &BTreeMap<String, [u8; 32]>) {
    output.extend_from_slice(
        &u64::try_from(values.len())
            .expect("map length fits u64")
            .to_le_bytes(),
    );
    let mut entries = values.iter().collect::<Vec<_>>();
    entries.sort_by(|(left, _), (right, _)| compare_encoded_keys(left, right));
    for (key, value) in entries {
        encode_string(output, key);
        output.extend_from_slice(value);
    }
}

fn encode_string_map(output: &mut Vec<u8>, values: &BTreeMap<String, String>) {
    output.extend_from_slice(
        &u64::try_from(values.len())
            .expect("map length fits u64")
            .to_le_bytes(),
    );
    let mut entries = values.iter().collect::<Vec<_>>();
    entries.sort_by(|(left, _), (right, _)| compare_encoded_keys(left, right));
    for (key, value) in entries {
        encode_string(output, key);
        encode_string(output, value);
    }
}

fn compare_encoded_keys(left: &str, right: &str) -> Ordering {
    // 把已编码的小端长度前缀读成大端整数，数值顺序就是原字节的词典序。
    // 例如 256 的前缀以 00 开头，必须排在以 01 开头的 1 之前。
    let left_prefix = u64::from_be_bytes(input_length_prefix(left.len()));
    let right_prefix = u64::from_be_bytes(input_length_prefix(right.len()));
    left_prefix
        .cmp(&right_prefix)
        .then_with(|| left.as_bytes().cmp(right.as_bytes()))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_collections_keep_length_prefixed_key_byte_order() {
        let keys: BTreeSet<_> = [
            "a".to_owned(),
            "ab".to_owned(),
            "é".to_owned(),
            "中".to_owned(),
            "🍊".to_owned(),
            "a".repeat(255),
            "b".repeat(256),
            "c".repeat(257),
            "d".repeat(512),
        ]
        .into_iter()
        .collect();
        let digests: BTreeMap<_, _> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| (key.clone(), [index as u8; 32]))
            .collect();
        let strings: BTreeMap<_, _> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| (key.clone(), format!("value-{index}")))
            .collect();
        let mut ordered: Vec<_> = keys
            .iter()
            .map(|key| {
                let mut bytes = Vec::new();
                encode_string(&mut bytes, key);
                (bytes, key)
            })
            .collect();
        ordered.sort_by(|(left, _), (right, _)| left.cmp(right));
        assert_eq!(ordered[0].1.len(), 256);
        assert_eq!(ordered[1].1.len(), 512);

        let header = (keys.len() as u64).to_le_bytes();
        let [mut names, mut digest_map, mut string_map] = [header; 3].map(Vec::from);
        for (encoded, key) in ordered {
            names.extend_from_slice(&encoded);
            digest_map.extend_from_slice(&encoded);
            digest_map.extend_from_slice(&digests[key]);
            string_map.extend_from_slice(&encoded);
            encode_string(&mut string_map, &strings[key]);
        }
        let [mut actual_names, mut actual_digests, mut actual_strings] =
            std::array::from_fn(|_| Vec::new());
        encode_strings(&mut actual_names, &keys);
        encode_digest_map(&mut actual_digests, &digests);
        encode_string_map(&mut actual_strings, &strings);
        assert_eq!(actual_names, names);
        assert_eq!(actual_digests, digest_map);
        assert_eq!(actual_strings, string_map);
    }
}
