//! 从 mdBook 源码提取 ````gugu` / ````gugu-test` 围栏与紧邻的检查标注。

/// 块的检查方式；由围栏前一行的 `<!-- docs-example: ... -->` 决定。
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Mode {
    /// 完整编译；无 `fn main` 的声明片段补空入口。
    Compile,
    /// 为单文件示例生成 bench harness，只编译，不运行测量。
    Bench,
    /// 只要求语法合法：语言/标准库自身声明的展示或刻意不完整的骨架。
    Parse,
    /// 已知实现缺口：必须带该诊断片段失败，修好后标注必须同步删掉。
    Gap(String),
}

#[derive(Clone, Debug)]
pub(super) struct Block {
    pub(super) ordinal: usize,
    pub(super) line: usize,
    pub(super) mode: Mode,
    /// 围栏前一行 `` `name.gg`： `` 给出的多文件示例模块名。
    pub(super) file: Option<String>,
    pub(super) code: String,
    /// 紧随其后、标注为 `output` 的 ````text` 围栏：完整程序的标准输出。
    pub(super) output: Option<String>,
}

const MARKER: &str = "<!-- docs-example:";

struct Fence<'a> {
    info: &'a str,
    open: usize,
    end: usize,
}

impl Fence<'_> {
    fn body(&self, lines: &[&str]) -> String {
        lines[self.open + 1..self.end]
            .iter()
            .flat_map(|line| [*line, "\n"])
            .collect()
    }
}

fn fences<'a>(lines: &'a [&'a str]) -> impl Iterator<Item = Fence<'a>> {
    let mut index = 0;
    std::iter::from_fn(move || {
        while index < lines.len() {
            let open = index;
            index += 1;
            let Some(info) = lines[open].trim_start().strip_prefix("```") else {
                continue;
            };
            let end = closing(lines, open);
            index = end + 1;
            return Some(Fence {
                info: info.trim(),
                open,
                end,
            });
        }
        None
    })
}

/// 配套清单与预期输出共享源码围栏的扫描规则，正文统一使用 LF。
pub(super) fn fenced_bodies(text: &str, info: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    fences(&lines)
        .filter(|fence| fence.info == info)
        .map(|fence| fence.body(&lines))
        .collect()
}

pub(super) fn blocks(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks: Vec<Block> = Vec::new();
    for fence in fences(&lines) {
        let index = fence.open;
        let (marker, label) = context(&lines[..index]);
        let code = fence.body(&lines);
        match fence.info {
            "gugu" | "gugu-test" => blocks.push(Block {
                ordinal: blocks.len() + 1,
                line: index + 1,
                mode: mode(marker, index),
                file: label,
                code,
                output: None,
            }),
            "text" if marker == Some("output") => {
                let program = program(&mut blocks, index);
                assert!(
                    matches!(program.mode, Mode::Compile),
                    "第 {} 行：output 只能修饰可执行的完整程序",
                    index + 1
                );
                assert!(
                    program.output.is_none(),
                    "第 {} 行：重复的 output",
                    index + 1
                );
                program.output = Some(code);
            }
            _ => assert!(
                marker.is_none(),
                "第 {} 行：标注只能修饰 gugu 围栏",
                index + 1
            ),
        }
    }
    blocks
}

/// output 归属最近的程序；多文件包归属其 `main.gg`。
fn program(blocks: &mut [Block], index: usize) -> &mut Block {
    let last = blocks
        .len()
        .checked_sub(1)
        .expect("output 标注必须跟在 gugu 围栏之后");
    let main = (0..=last)
        .rev()
        .take_while(|&at| blocks[at].file.is_some())
        .find(|&at| blocks[at].file.as_deref() == Some("main.gg"));
    assert!(
        main.is_some() || blocks[last].file.is_none(),
        "第 {} 行：多文件包缺少 main.gg",
        index + 1
    );
    &mut blocks[main.unwrap_or(last)]
}

fn closing(lines: &[&str], open: usize) -> usize {
    (open + 1..lines.len())
        .find(|&line| lines[line].trim_start().starts_with("```"))
        .unwrap_or_else(|| panic!("第 {} 行的围栏没有闭合", open + 1))
}

/// 围栏前的最近非空行：标注注释或多文件标签（标签可位于标注之前）。
fn context<'a>(before: &[&'a str]) -> (Option<&'a str>, Option<String>) {
    let mut previous = before
        .iter()
        .rev()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty());
    let mut marker = None;
    let mut line = previous.next();
    if let Some(text) = line.and_then(|text| text.strip_prefix(MARKER)) {
        marker = Some(text.strip_suffix("-->").expect("标注必须单行闭合").trim());
        line = previous.next();
    }
    let label = line
        .and_then(|text| text.strip_prefix('`'))
        .and_then(|text| text.strip_suffix("`：").or_else(|| text.strip_suffix("`:")))
        .filter(|name| name.ends_with(".gg"))
        .map(str::to_owned);
    (marker, label)
}

fn mode(marker: Option<&str>, index: usize) -> Mode {
    match marker {
        None => Mode::Compile,
        Some("bench") => Mode::Bench,
        Some("parse") => Mode::Parse,
        Some(text) => match text.strip_prefix("gap ") {
            Some(message) => Mode::Gap(message.trim().to_owned()),
            None => panic!("第 {} 行：未知标注 `{text}`", index + 1),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{blocks, fenced_bodies};

    const PROGRAM: &str = "```gugu\nfn main() {}\n```\n";
    const HELPER: &str = "```gugu\npub fn value() int = 42\n```\n";
    const OUTPUT: &str = "\n<!-- docs-example: output -->\n```text\n42\n```\n";

    #[test]
    fn guide_fences_preserve_order_and_body_under_lf_and_crlf() {
        let markdown = format!(
            "```toml\nfirst = true\n```\n{PROGRAM}{OUTPUT}\n\
             ```toml\nsecond = true\n```\n```text\ndetailed\n\noutput\n```\n"
        );
        for page in [markdown.clone(), markdown.replace('\n', "\r\n")] {
            assert_eq!(
                fenced_bodies(&page, "toml"),
                ["first = true\n", "second = true\n"]
            );
            assert_eq!(
                fenced_bodies(&page, "text"),
                ["42\n", "detailed\n\noutput\n"]
            );
            let programs = blocks(&page);
            let [program] = programs.as_slice() else {
                panic!("必须保留唯一的完整程序");
            };
            assert_eq!(program.code, "fn main() {}\n");
            assert_eq!(program.output.as_deref(), Some("42\n"));
        }
    }

    #[test]
    fn output_requires_runnable_program() {
        let single = blocks(&format!("{PROGRAM}{OUTPUT}"));
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].output.as_deref(), Some("42\n"));
        let package = blocks(&format!(
            "`main.gg`：\n{PROGRAM}\n`helper.gg`：\n<!-- docs-example: parse -->\n{HELPER}{OUTPUT}"
        ));
        assert_eq!(package.len(), 2);
        assert_eq!(package[0].file.as_deref(), Some("main.gg"));
        assert_eq!(package[0].output.as_deref(), Some("42\n"));
        assert!(package[1].output.is_none());

        fn rejected(markdown: &str, line: usize) {
            let error = std::panic::catch_unwind(|| blocks(markdown))
                .expect_err("non-running examples must not accept expected stdout");
            let expected = format!("第 {line} 行：output 只能修饰可执行的完整程序");
            assert_eq!(error.downcast_ref::<String>(), Some(&expected));
        }
        for mode in ["parse", "gap missing example feature", "bench"] {
            rejected(
                &format!("<!-- docs-example: {mode} -->\n{PROGRAM}{OUTPUT}"),
                7,
            );
        }
        rejected(
            &format!(
                "`main.gg`：\n<!-- docs-example: parse -->\n{PROGRAM}\n`helper.gg`：\n{HELPER}{OUTPUT}"
            ),
            13,
        );
    }
}
