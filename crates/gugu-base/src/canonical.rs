//! 编译器内部的确定性二进制编码基础。
//!
//! 所有整数使用小端固定宽度；变长字段使用 `u64` 长度前缀；枚举使用 `u16`
//! 判别值。解码器统一检查截断、长度溢出和尾随字节，适合 query 身份与 IR 指纹。

use serde::de::{self, DeserializeOwned, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde::ser::{
    self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant,
};
use serde::{Deserializer, Serialize, Serializer};
use std::fmt;

/// 二进制编码 revision，进入每个 query key，拒绝旧 JSON 缓存。
///
/// revision 2：`Span` 的表身份移出规范编码，物化表与 query 缓存都能被另一会话逐字节重建。
/// revision 8：异步调用与普通调用一样保存单态化调用点。
/// revision 9：HIR 变参记录保留实际存储类型，GIR 不再编码独立的变参切片指令。
/// revision 10：冻结类型的直接指针区间保留首字下标。
/// revision 11：异步函数目标只保存在可重写的操作数列表中。
/// revision 12：引用统一为内部根，原始调度句柄不参与扫描，直接根只用区间表示。
/// revision 13：符号常量算术保存操作数位宽与完整的中间常量位型。
pub const REVISION: u32 = 13;

/// 编解码错误。
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error(String);

impl Error {
    fn message(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl ser::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::message(message.to_string())
    }
}
impl de::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::message(message.to_string())
    }
}

/// 将可序列化对象编码为稳定二进制。
pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    let mut output = Vec::new();
    encode_into(&mut output, value)?;
    Ok(output)
}

/// 将可序列化对象的规范二进制追加到现有缓冲尾部。
#[inline]
pub fn encode_into<T: Serialize + ?Sized>(output: &mut Vec<u8>, value: &T) -> Result<(), Error> {
    value.serialize(Encoder { output })
}

/// 向缓冲尾部写入规范编码的 `u64` 序列长度前缀。
#[inline]
pub fn write_len(output: &mut Vec<u8>, length: usize) -> Result<(), Error> {
    let length = u64::try_from(length).map_err(|_| Error::message("规范编码长度超过 u64"))?;
    output.extend_from_slice(&length.to_le_bytes());
    Ok(())
}

/// 顺序流式解码器：支持在单次解码中记录字段或序列元素的原始字节区间，
/// 供不可变前缀表做逐字节零重编码拼接。
pub struct Reader<'a> {
    decoder: Decoder<'a>,
    total: usize,
}

impl<'a> Reader<'a> {
    #[inline]
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            decoder: Decoder { bytes },
            total: bytes.len(),
        }
    }

    /// 返回当前已消费字节数。
    #[inline]
    pub fn offset(&self) -> usize {
        self.total - self.decoder.bytes.len()
    }

    /// 解码下一个规范编码值。
    #[inline]
    pub fn read<T: DeserializeOwned>(&mut self) -> Result<T, Error> {
        T::deserialize(&mut self.decoder)
    }

    /// 读取一个序列的 `u64` 长度前缀。
    #[inline]
    pub fn read_seq_len(&mut self) -> Result<usize, Error> {
        self.decoder.length()
    }

    /// 校验输入已被完整消费，拒绝尾随字节。
    #[inline]
    pub fn finish(self) -> Result<(), Error> {
        if !self.decoder.bytes.is_empty() {
            return Err(Error::message("规范编码含尾随字节"));
        }
        Ok(())
    }
}

/// 复用线程局部编码缓冲将对象编码后交由哈希闭包消费，避免频繁分配/释放大型临时缓冲。
fn with_encoded<T: Serialize + ?Sized, R>(
    value: &T,
    consume: impl FnOnce(&[u8]) -> R,
) -> Result<R, Error> {
    const MAX_RETAINED_CAPACITY: usize = 4 * 1024 * 1024;
    thread_local! {
        static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    SCRATCH.with(|cell| {
        if let Ok(mut buffer) = cell.try_borrow_mut() {
            buffer.clear();
            let encoded = value.serialize(Encoder {
                output: &mut buffer,
            });
            let result = encoded.map(|()| consume(&buffer));
            if buffer.capacity() > MAX_RETAINED_CAPACITY {
                buffer.clear();
                buffer.shrink_to(MAX_RETAINED_CAPACITY);
            }
            result
        } else {
            let mut local = Vec::new();
            value.serialize(Encoder { output: &mut local })?;
            Ok(consume(&local))
        }
    })
}

/// 以域隔离摘要 `blake3(domain || 0 || canonical(value))` 对对象求指纹，结果与 `hash_domain(domain, &to_vec(value)?)` 逐字节一致。
pub fn hash_domain<T: Serialize + ?Sized>(domain: &str, value: &T) -> Result<[u8; 32], Error> {
    with_encoded(value, |bytes| crate::hash::hash_domain(domain, bytes))
}

/// 以 `blake3::Hasher::new_derive_key(context)` 对规范编码字节求指纹，结果与对 `to_vec(value)?` 派生完全一致。
pub fn hash_derive_key<T: Serialize + ?Sized>(context: &str, value: &T) -> Result<[u8; 32], Error> {
    with_encoded(value, |bytes| {
        *blake3::Hasher::new_derive_key(context)
            .update(bytes)
            .finalize()
            .as_bytes()
    })
}

/// 解码一个完整稳定二进制对象；尾随字节会被拒绝。
pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    let mut decoder = Decoder { bytes };
    let value = T::deserialize(&mut decoder)?;
    if !decoder.bytes.is_empty() {
        return Err(Error::message("规范编码含尾随字节"));
    }
    Ok(value)
}

struct Encoder<'a> {
    output: &'a mut Vec<u8>,
}

impl Encoder<'_> {
    #[inline]
    fn length(&mut self, length: usize) -> Result<(), Error> {
        self.output.extend_from_slice(
            &u64::try_from(length)
                .map_err(|_| Error::message("规范编码长度超过 u64"))?
                .to_le_bytes(),
        );
        Ok(())
    }
    #[inline]
    fn variant(&mut self, index: u32) {
        let index = u16::try_from(index).expect("IR schema 的枚举变体数量小于 65536");
        self.output.extend_from_slice(&index.to_le_bytes());
    }
    #[inline]
    fn child<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Error> {
        value.serialize(Encoder {
            output: self.output,
        })
    }
}

impl<'a> Serializer for Encoder<'a> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Sequence<'a>;
    type SerializeTuple = KnownSequence<'a>;
    type SerializeTupleStruct = KnownSequence<'a>;
    type SerializeTupleVariant = KnownSequence<'a>;
    type SerializeMap = MapEncoder<'a>;
    type SerializeStruct = StructSequence<'a>;
    type SerializeStructVariant = StructSequence<'a>;

    #[inline]
    fn serialize_bool(self, value: bool) -> Result<(), Self::Error> {
        self.output.push(u8::from(value));
        Ok(())
    }
    #[inline]
    fn serialize_i8(self, value: i8) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_i16(self, value: i16) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_i32(self, value: i32) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_i64(self, value: i64) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_i128(self, value: i128) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_u8(self, value: u8) -> Result<(), Self::Error> {
        self.output.push(value);
        Ok(())
    }
    #[inline]
    fn serialize_u16(self, value: u16) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_u32(self, value: u32) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_u64(self, value: u64) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_u128(self, value: u128) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_f32(self, value: f32) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_f64(self, value: f64) -> Result<(), Self::Error> {
        self.output.extend_from_slice(&value.to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_char(self, value: char) -> Result<(), Self::Error> {
        self.output
            .extend_from_slice(&u32::from(value).to_le_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_str(mut self, value: &str) -> Result<(), Self::Error> {
        self.length(value.len())?;
        self.output.extend_from_slice(value.as_bytes());
        Ok(())
    }
    #[inline]
    fn serialize_bytes(mut self, value: &[u8]) -> Result<(), Self::Error> {
        self.length(value.len())?;
        self.output.extend_from_slice(value);
        Ok(())
    }
    #[inline]
    fn serialize_none(self) -> Result<(), Self::Error> {
        self.output.push(0);
        Ok(())
    }
    fn serialize_some<T: ?Sized + Serialize>(mut self, value: &T) -> Result<(), Self::Error> {
        self.output.push(1);
        self.child(value)
    }
    fn serialize_unit(self) -> Result<(), Self::Error> {
        Ok(())
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), Self::Error> {
        Ok(())
    }
    #[inline]
    fn serialize_unit_variant(
        mut self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
    ) -> Result<(), Self::Error> {
        self.variant(index);
        Ok(())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        mut self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.child(value)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        mut self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Result<(), Self::Error> {
        self.variant(index);
        self.child(value)
    }
    #[inline]
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
        Sequence::new(self.output, len)
    }
    #[inline]
    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Self::Error> {
        KnownSequence::new(self.output, len)
    }
    #[inline]
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleStruct, Self::Error> {
        KnownSequence::new(self.output, len)
    }
    #[inline]
    fn serialize_tuple_variant(
        mut self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Self::Error> {
        self.variant(index);
        KnownSequence::new(self.output, len)
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
        let capacity = len.unwrap_or(0);
        Ok(MapEncoder {
            output: self.output,
            scratch: Vec::with_capacity(capacity.saturating_mul(16)),
            entries: Vec::with_capacity(capacity),
            pending_key: None,
        })
    }
    #[inline]
    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, Self::Error> {
        Ok(StructSequence {
            output: self.output,
        })
    }
    #[inline]
    fn serialize_struct_variant(
        mut self,
        _name: &'static str,
        index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, Self::Error> {
        self.variant(index);
        Ok(StructSequence {
            output: self.output,
        })
    }
    fn is_human_readable(&self) -> bool {
        false
    }
}

/// 结构体与结构体变体的零开销顺序编码：不写长度前缀，省去逐字段计数与结束回填。
struct StructSequence<'a> {
    output: &'a mut Vec<u8>,
}

impl SerializeStruct for StructSequence<'_> {
    type Ok = ();
    type Error = Error;
    #[inline]
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        value.serialize(Encoder {
            output: self.output,
        })
    }
    #[inline]
    fn end(self) -> Result<(), Error> {
        Ok(())
    }
}

impl SerializeStructVariant for StructSequence<'_> {
    type Ok = ();
    type Error = Error;
    #[inline]
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        value.serialize(Encoder {
            output: self.output,
        })
    }
    #[inline]
    fn end(self) -> Result<(), Error> {
        Ok(())
    }
}

/// 固定长度元组编码：构造时直接写入长度前缀，无需结束时回填输出切片。
struct KnownSequence<'a> {
    output: &'a mut Vec<u8>,
    expected: usize,
    written: usize,
}

impl<'a> KnownSequence<'a> {
    #[inline]
    fn new(output: &'a mut Vec<u8>, expected: usize) -> Result<Self, Error> {
        let length =
            u64::try_from(expected).map_err(|_| Error::message("规范编码序列长度超过 u64"))?;
        output.extend_from_slice(&length.to_le_bytes());
        Ok(Self {
            output,
            expected,
            written: 0,
        })
    }
    #[inline]
    fn element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Error> {
        value.serialize(Encoder {
            output: self.output,
        })?;
        self.written += 1;
        Ok(())
    }
    #[inline]
    fn finish(self) -> Result<(), Error> {
        if self.expected != self.written {
            return Err(Error::message("规范编码序列长度不符"));
        }
        Ok(())
    }
}

impl SerializeTuple for KnownSequence<'_> {
    type Ok = ();
    type Error = Error;
    #[inline]
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Error> {
        self.element(value)
    }
    #[inline]
    fn end(self) -> Result<(), Error> {
        self.finish()
    }
}

impl SerializeTupleStruct for KnownSequence<'_> {
    type Ok = ();
    type Error = Error;
    #[inline]
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Error> {
        self.element(value)
    }
    #[inline]
    fn end(self) -> Result<(), Error> {
        self.finish()
    }
}

impl SerializeTupleVariant for KnownSequence<'_> {
    type Ok = ();
    type Error = Error;
    #[inline]
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Error> {
        self.element(value)
    }
    #[inline]
    fn end(self) -> Result<(), Error> {
        self.finish()
    }
}

struct Sequence<'a> {
    output: &'a mut Vec<u8>,
    written: usize,
    prefix: usize,
    hint: Option<usize>,
}
impl<'a> Sequence<'a> {
    #[inline]
    fn new(output: &'a mut Vec<u8>, hint: Option<usize>) -> Result<Self, Error> {
        let prefix = output.len();
        let initial = match hint {
            Some(length) => {
                u64::try_from(length).map_err(|_| Error::message("规范编码序列长度超过 u64"))?
            }
            None => 0,
        };
        output.extend_from_slice(&initial.to_le_bytes());
        Ok(Self {
            output,
            written: 0,
            prefix,
            hint,
        })
    }
    #[inline]
    fn element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Error> {
        value.serialize(Encoder {
            output: self.output,
        })?;
        self.written += 1;
        Ok(())
    }
    #[inline]
    fn finish(self) -> Result<(), Error> {
        if self.hint != Some(self.written) {
            let length = u64::try_from(self.written)
                .map_err(|_| Error::message("规范编码序列长度超过 u64"))?;
            self.output[self.prefix..self.prefix + 8].copy_from_slice(&length.to_le_bytes());
        }
        Ok(())
    }
}
impl SerializeSeq for Sequence<'_> {
    type Ok = ();
    type Error = Error;
    #[inline]
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Error> {
        self.element(value)
    }
    #[inline]
    fn end(self) -> Result<(), Error> {
        self.finish()
    }
}

struct MapEncoder<'a> {
    output: &'a mut Vec<u8>,
    // 所有键值编码连续落入单个临时缓冲，避免逐条目分配两次 Vec<u8>。
    scratch: Vec<u8>,
    entries: Vec<(usize, usize, usize)>,
    pending_key: Option<(usize, usize)>,
}
impl SerializeMap for MapEncoder<'_> {
    type Ok = ();
    type Error = Error;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), Error> {
        let start = self.scratch.len();
        key.serialize(Encoder {
            output: &mut self.scratch,
        })?;
        self.pending_key = Some((start, self.scratch.len()));
        Ok(())
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), Error> {
        let (key_start, key_end) = self
            .pending_key
            .take()
            .ok_or_else(|| Error::message("规范映射值缺少 key"))?;
        value.serialize(Encoder {
            output: &mut self.scratch,
        })?;
        self.entries.push((key_start, key_end, self.scratch.len()));
        Ok(())
    }
    fn end(mut self) -> Result<(), Error> {
        if self.pending_key.is_some() {
            return Err(Error::message("规范映射 key 缺少值"));
        }
        let scratch = &self.scratch;
        self.entries
            .sort_by(|left, right| scratch[left.0..left.1].cmp(&scratch[right.0..right.1]));
        let length = u64::try_from(self.entries.len())
            .map_err(|_| Error::message("规范编码映射长度超过 u64"))?;
        self.output.extend_from_slice(&length.to_le_bytes());
        for (key_start, _key_end, value_end) in self.entries {
            self.output
                .extend_from_slice(&self.scratch[key_start..value_end]);
        }
        Ok(())
    }
}

struct Decoder<'a> {
    // 只保存尚未消费的后缀，逐字段读取不再重复计算累计偏移。
    bytes: &'a [u8],
}
impl<'a> Decoder<'a> {
    #[inline]
    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let (bytes, remaining) = self
            .bytes
            .split_at_checked(length)
            .ok_or_else(|| Error::message("规范编码被截断"))?;
        self.bytes = remaining;
        Ok(bytes)
    }
    #[inline]
    fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    #[inline]
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().expect("u32 width"),
        ))
    }
    #[inline]
    fn length(&mut self) -> Result<usize, Error> {
        usize::try_from(u64::from_le_bytes(
            self.take(8)?.try_into().expect("u64 宽度"),
        ))
        .map_err(|_| Error::message("规范编码长度不适配宿主"))
    }
    #[inline]
    fn sequence<'de>(&'de mut self, length: usize) -> SequenceAccess<'de, 'a> {
        SequenceAccess {
            decoder: self,
            remaining: length,
        }
    }
}
struct SequenceAccess<'a, 'de> {
    decoder: &'a mut Decoder<'de>,
    remaining: usize,
}
impl<'de> SeqAccess<'de> for SequenceAccess<'_, 'de> {
    type Error = Error;
    #[inline]
    fn next_element_seed<T: de::DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Error> {
        if self.remaining == 0 {
            return Ok(None);
        }
        self.remaining -= 1;
        seed.deserialize(&mut *self.decoder).map(Some)
    }
    #[inline]
    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining.min(self.decoder.bytes.len()))
    }
}
struct MapAccessImpl<'a, 'de> {
    decoder: &'a mut Decoder<'de>,
    remaining: usize,
    value_pending: bool,
    previous_key: Option<&'de [u8]>,
}
impl<'de> MapAccess<'de> for MapAccessImpl<'_, 'de> {
    type Error = Error;
    #[inline]
    fn next_key_seed<K: de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        if self.value_pending {
            return Err(Error::message("规范映射前一个值尚未消费"));
        }
        if self.remaining == 0 {
            return Ok(None);
        }
        self.value_pending = true;
        let start = self.decoder.bytes;
        let key = seed.deserialize(&mut *self.decoder)?;
        let bytes = &start[..start.len() - self.decoder.bytes.len()];
        if self.previous_key.is_some_and(|previous| previous >= bytes) {
            return Err(Error::message("规范映射 key 未严格排序或重复"));
        }
        self.previous_key = Some(bytes);
        Ok(Some(key))
    }
    #[inline]
    fn next_value_seed<V: de::DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        if !self.value_pending {
            return Err(Error::message("规范映射未读取 key 就请求值"));
        }
        self.value_pending = false;
        self.remaining -= 1;
        seed.deserialize(&mut *self.decoder)
    }
    #[inline]
    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining.min(self.decoder.bytes.len()))
    }
}
struct EnumAccessImpl<'a, 'de> {
    decoder: &'a mut Decoder<'de>,
    index: u32,
}
impl<'a, 'de> EnumAccess<'de> for EnumAccessImpl<'a, 'de> {
    type Error = Error;
    type Variant = VariantAccessImpl<'a, 'de>;
    #[inline]
    fn variant_seed<V: de::DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Error> {
        let value =
            seed.deserialize(serde::de::value::U32Deserializer::<Error>::new(self.index))?;
        Ok((
            value,
            VariantAccessImpl {
                decoder: self.decoder,
            },
        ))
    }
}
struct VariantAccessImpl<'a, 'de> {
    decoder: &'a mut Decoder<'de>,
}
impl<'a, 'de> VariantAccess<'de> for VariantAccessImpl<'a, 'de> {
    type Error = Error;
    #[inline]
    fn unit_variant(self) -> Result<(), Error> {
        Ok(())
    }
    #[inline]
    fn newtype_variant_seed<T: de::DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Error> {
        seed.deserialize(self.decoder)
    }
    #[inline]
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_tuple(self.decoder, len, visitor)
    }
    #[inline]
    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        de::Deserializer::deserialize_struct(self.decoder, "variant", fields, visitor)
    }
}

impl<'de> Deserializer<'de> for &mut Decoder<'de> {
    type Error = Error;
    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, Error> {
        Err(Error::message("规范编码不支持 deserialize_any"))
    }
    #[inline]
    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.byte()? {
            0 => visitor.visit_bool(false),
            1 => visitor.visit_bool(true),
            _ => Err(Error::message("规范编码 bool 判别值无效")),
        }
    }
    #[inline]
    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_i8(i8::from_le_bytes(
            self.take(1)?.try_into().expect("i8 width"),
        ))
    }
    #[inline]
    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_i16(i16::from_le_bytes(
            self.take(2)?.try_into().expect("i16 width"),
        ))
    }
    #[inline]
    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_i32(i32::from_le_bytes(
            self.take(4)?.try_into().expect("i32 width"),
        ))
    }
    #[inline]
    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_i64(i64::from_le_bytes(
            self.take(8)?.try_into().expect("i64 width"),
        ))
    }
    #[inline]
    fn deserialize_i128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_i128(i128::from_le_bytes(
            self.take(16)?.try_into().expect("i128 width"),
        ))
    }
    #[inline]
    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u8(self.byte()?)
    }
    #[inline]
    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u16(u16::from_le_bytes(
            self.take(2)?.try_into().expect("u16 width"),
        ))
    }
    #[inline]
    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u32(self.u32()?)
    }
    #[inline]
    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u64(u64::from_le_bytes(
            self.take(8)?.try_into().expect("u64 width"),
        ))
    }
    #[inline]
    fn deserialize_u128<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u128(u128::from_le_bytes(
            self.take(16)?.try_into().expect("u128 width"),
        ))
    }
    #[inline]
    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_f32(f32::from_le_bytes(
            self.take(4)?.try_into().expect("f32 width"),
        ))
    }
    #[inline]
    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_f64(f64::from_le_bytes(
            self.take(8)?.try_into().expect("f64 width"),
        ))
    }
    #[inline]
    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        char::from_u32(self.u32()?)
            .ok_or_else(|| Error::message("规范编码字符无效"))
            .and_then(|value| visitor.visit_char(value))
    }
    #[inline]
    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let length = self.length()?;
        let bytes = self.take(length)?;
        let value =
            std::str::from_utf8(bytes).map_err(|_| Error::message("规范编码字符串不是 UTF-8"))?;
        visitor.visit_borrowed_str(value)
    }
    #[inline]
    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let length = self.length()?;
        let bytes = self.take(length)?;
        let value = String::from_utf8(bytes.to_owned())
            .map_err(|_| Error::message("规范编码字符串不是 UTF-8"))?;
        visitor.visit_string(value)
    }
    #[inline]
    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let length = self.length()?;
        let bytes = self.take(length)?;
        visitor.visit_borrowed_bytes(bytes)
    }
    #[inline]
    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let length = self.length()?;
        visitor.visit_byte_buf(self.take(length)?.to_owned())
    }
    #[inline]
    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.byte()? {
            0 => visitor.visit_none(),
            1 => visitor.visit_some(self),
            _ => Err(Error::message("规范编码 Option 判别值无效")),
        }
    }
    #[inline]
    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }
    #[inline]
    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }
    #[inline]
    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }
    #[inline]
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let length = self.length()?;
        let mut access = self.sequence(length);
        let value = visitor.visit_seq(&mut access)?;
        if access.remaining != 0 {
            return Err(Error::message("规范编码序列未完整消费"));
        }
        Ok(value)
    }
    #[inline]
    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        length: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        if self.length()? != length {
            return Err(Error::message("规范编码元组长度不符"));
        }
        let mut access = self.sequence(length);
        let value = visitor.visit_seq(&mut access)?;
        if access.remaining != 0 {
            return Err(Error::message("规范编码元组未完整消费"));
        }
        Ok(value)
    }
    #[inline]
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        length: usize,
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_tuple(length, visitor)
    }
    #[inline]
    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let length = self.length()?;
        let mut access = MapAccessImpl {
            decoder: self,
            remaining: length,
            value_pending: false,
            previous_key: None,
        };
        let value = visitor.visit_map(&mut access)?;
        if access.remaining != 0 || access.value_pending {
            return Err(Error::message("规范编码映射未完整消费"));
        }
        Ok(value)
    }
    #[inline]
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let mut access = self.sequence(fields.len());
        let value = visitor.visit_seq(&mut access)?;
        if access.remaining != 0 {
            return Err(Error::message("规范编码结构未完整消费"));
        }
        Ok(value)
    }
    #[inline]
    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let index = u32::from(u16::from_le_bytes(
            self.take(2)?.try_into().expect("u16 宽度"),
        ));
        visitor.visit_enum(EnumAccessImpl {
            decoder: self,
            index,
        })
    }
    #[inline]
    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_u32(visitor)
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, Error> {
        Err(Error::message("规范编码不支持忽略未知字段"))
    }
    #[inline]
    fn is_human_readable(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{from_slice, to_vec};
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    struct Sample {
        number: u32,
        label: String,
        values: Vec<u8>,
        choice: Choice,
        optional: Option<[u8; 2]>,
        map: BTreeMap<String, u16>,
    }
    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    enum Choice {
        Empty,
        Pair(u16, bool),
        Named { key: String },
    }

    #[test]
    fn round_trip_is_deterministic_and_rejects_malformed_payloads() {
        let mut map = BTreeMap::new();
        map.insert("b".to_owned(), 2);
        map.insert("a".to_owned(), 1);
        let value = Sample {
            number: 7,
            label: "gugu".to_owned(),
            values: vec![1, 2, 3],
            choice: Choice::Named {
                key: "x".to_owned(),
            },
            optional: Some([4, 5]),
            map,
        };
        let bytes = to_vec(&value).expect("encode");
        assert_eq!(bytes, to_vec(&value).expect("encode again"));
        assert_eq!(from_slice::<Sample>(&bytes).expect("decode"), value);
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(from_slice::<Sample>(&trailing).is_err());
        for length in 0..bytes.len() {
            assert!(from_slice::<Sample>(&bytes[..length]).is_err());
        }
    }

    #[test]
    fn map_insertion_order_does_not_change_bytes_and_decode_rejects_duplicate_keys() {
        use std::collections::HashMap;
        let first: HashMap<u16, u8> = [(256, 3), (1, 7)].into_iter().collect();
        let second: HashMap<u16, u8> = [(1, 7), (256, 3)].into_iter().collect();
        let bytes = to_vec(&first).expect("映射编码");
        assert_eq!(bytes, to_vec(&second).expect("反序插入映射编码"));
        assert_eq!(
            from_slice::<HashMap<u16, u8>>(&bytes).expect("映射解码"),
            first
        );
        let mut duplicate = bytes.clone();
        duplicate[11..13].copy_from_slice(&bytes[8..10]);
        assert!(from_slice::<HashMap<u16, u8>>(&duplicate).is_err());
        let mut unordered = bytes;
        let left = unordered[8..11].to_vec();
        let right = unordered[11..14].to_vec();
        unordered[8..11].copy_from_slice(&right);
        unordered[11..14].copy_from_slice(&left);
        assert!(from_slice::<HashMap<u16, u8>>(&unordered).is_err());
    }

    #[test]
    fn tags_lengths_and_utf8_are_checked() {
        for choice in [
            Choice::Empty,
            Choice::Pair(13, true),
            Choice::Named {
                key: "喵".to_owned(),
            },
        ] {
            let bytes = to_vec(&choice).expect("枚举编码");
            assert_eq!(from_slice::<Choice>(&bytes).expect("枚举解码"), choice);
        }
        assert_eq!(
            from_slice::<Option<u32>>(&to_vec(&Some(42_u32)).expect("Option 编码"))
                .expect("Option 解码"),
            Some(42)
        );
        assert_eq!(from_slice::<Option<u32>>(&[0]).expect("None 解码"), None);
        assert!(from_slice::<Option<u32>>(&[2]).is_err());
        assert!(from_slice::<bool>(&[2]).is_err());
        assert!(from_slice::<Choice>(&u16::MAX.to_le_bytes()).is_err());
        assert!(from_slice::<Vec<u8>>(&u64::MAX.to_le_bytes()).is_err());
        let mut invalid_utf8 = 1_u64.to_le_bytes().to_vec();
        invalid_utf8.push(255);
        assert!(from_slice::<String>(&invalid_utf8).is_err());
        let pair = (7_u16, [2_u8, 3]);
        assert_eq!(
            from_slice::<(u16, [u8; 2])>(&to_vec(&pair).expect("元组编码")).expect("元组解码"),
            pair
        );
        assert!(from_slice::<Sample>(br#"{"number":7}"#).is_err());
    }

    #[test]
    fn remaining_input_preserves_nested_keys_and_zero_byte_values() {
        #[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        struct Empty {}

        type Nested = BTreeMap<(u16, String), BTreeMap<String, Vec<Empty>>>;
        let value: Nested = [(
            (256, "外层".into()),
            [("内层".into(), vec![Empty {}, Empty {}])].into(),
        )]
        .into();
        let bytes = to_vec(&value).unwrap();
        assert_eq!(from_slice::<Nested>(&bytes).unwrap(), value);
        assert_eq!(
            from_slice::<Vec<()>>(&to_vec(&vec![(); 3]).unwrap()).unwrap(),
            vec![(); 3]
        );
        let mut oversized = to_vec(&(7_u8, String::new())).unwrap();
        oversized[9..17].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(from_slice::<(u8, String)>(&oversized).is_err());
    }

    #[test]
    fn scalar_bits_survive_unaligned_reads() {
        // 首个 u8 刻意打破后续字段对齐，浮点数按位比较以覆盖 NaN 与负零。
        let value = (
            1_u8,
            u128::MAX,
            i128::MIN,
            '喵',
            -0.0_f32,
            f64::from_bits(0x7ff8_0000_0000_1234),
        );
        let bytes = to_vec(&value).unwrap();
        let decoded: (u8, u128, i128, char, f32, f64) = from_slice(&bytes).unwrap();
        assert_eq!(
            (decoded.0, decoded.1, decoded.2, decoded.3),
            (value.0, value.1, value.2, value.3)
        );
        assert_eq!(decoded.4.to_bits(), value.4.to_bits());
        assert_eq!(decoded.5.to_bits(), value.5.to_bits());
        assert_eq!(to_vec(&decoded).unwrap(), bytes);
    }

    #[test]
    fn reusable_buffer_hashes_match_to_vec_hashes() {
        let sample = Choice::Named {
            key: "喵".to_owned(),
        };
        let bytes = to_vec(&sample).expect("编码");
        assert_eq!(
            super::hash_domain("gugu-test-domain-v1", &sample).expect("域摘要"),
            crate::hash::hash_domain("gugu-test-domain-v1", &bytes)
        );
        assert_eq!(
            super::hash_derive_key("gugu-test-derive-v1", &sample).expect("派生摘要"),
            *blake3::Hasher::new_derive_key("gugu-test-derive-v1")
                .update(&bytes)
                .finalize()
                .as_bytes()
        );
    }
}
