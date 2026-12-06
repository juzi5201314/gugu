//! 解析表只持久化位置身份；路径与行列由已核对内容摘要的源码表在安装时重建。

use crate::source::{ExpansionId, SourceFileId, Span};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Serialize, Deserialize)]
struct Position {
    file: SourceFileId,
    start: u32,
    end: u32,
    expansion: ExpansionId,
}

impl From<&Span> for Position {
    fn from(span: &Span) -> Self {
        Self {
            file: span.file(),
            start: span.start(),
            end: span.end(),
            expansion: span.expansion(),
        }
    }
}

impl Position {
    fn into_span(self) -> Span {
        Span::from_persistent(self.file, self.start, self.end, self.expansion)
    }
}

pub fn serialize<S: Serializer>(span: &Span, serializer: S) -> Result<S::Ok, S::Error> {
    Position::from(span).serialize(serializer)
}

pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Span, D::Error> {
    Position::deserialize(deserializer).map(Position::into_span)
}

pub mod optional {
    use super::*;

    pub fn serialize<S: Serializer>(span: &Option<Span>, serializer: S) -> Result<S::Ok, S::Error> {
        span.as_ref().map(Position::from).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Span>, D::Error> {
        Option::<Position>::deserialize(deserializer)
            .map(|position| position.map(Position::into_span))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical;
    use crate::source::{SourceMap, SourceSnapshot};

    #[derive(Serialize, Deserialize)]
    struct Positions {
        #[serde(with = "super")]
        required: Span,
        #[serde(with = "super::optional")]
        optional: Option<Span>,
    }

    #[test]
    fn compact_positions_preserve_default_span_encoding_and_restore_metadata() {
        let sources = SourceMap::new(vec![
            SourceSnapshot::from_str(
                "std/example.gg",
                include_str!("../parsed_prefix/fixtures/example.gg"),
            )
            .unwrap(),
        ])
        .unwrap();
        let span = sources
            .span(SourceFileId::new(0), 20, 23, ExpansionId::ROOT)
            .unwrap();
        let ordinary = canonical::to_vec(&span).unwrap();
        let restored: Span = canonical::from_slice(&ordinary).unwrap();
        assert_eq!(restored.path(), span.path());
        assert_eq!(
            (restored.line(), restored.column()),
            (span.line(), span.column())
        );
        for optional in [None, Some(span.clone())] {
            let positions = Positions {
                required: span.clone(),
                optional,
            };
            let encoded = canonical::to_vec(&positions).unwrap();
            assert_eq!(
                encoded.len(),
                16 + 1 + usize::from(positions.optional.is_some()) * 16
            );
            let decoded: Positions = canonical::from_slice(&encoded).unwrap();
            assert!(decoded.required.path().as_os_str().is_empty());
            assert_eq!(sources.restore_span(&decoded.required).unwrap(), span);
            assert_eq!(
                decoded
                    .optional
                    .as_ref()
                    .map(|span| sources.restore_span(span).unwrap()),
                positions.optional
            );
        }
    }
}
