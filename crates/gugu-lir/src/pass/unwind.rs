//! 异常调用只传递 Mem；真正的值搬运由每个调用独有的 cleanup 落地块完成。
use super::rewrite::{Editor, Term};
use crate::body::{Type, ValueType};

/// 不能在调用前预写 cleanup 参数槽：调用可以回收/移动受管对象，源根的物理位置才会被更新。
/// 将普通值的使用移到独立落地块的普通 Jump，使其在调用期间活跃并使用常规根与并行拷贝路径。
pub fn run(editor: &mut Editor) -> bool {
    let edges: Vec<_> = editor
        .edges()
        .filter(|(_, edge)| edge.unwind && edge.arguments.len() > 1)
        .map(|(id, _)| id)
        .collect();
    for &id in &edges {
        let edge = editor.edge(id).expect("活跃 unwind 边").clone();
        let source = editor
            .block(edge.to)
            .expect("活跃 cleanup 块")
            .source
            .clone();
        let landing = editor.add_block(vec![(ValueType::scalar(Type::Mem), None)], source, true);
        // 原 Invoke Mem 只在自己的边上使用，其余值原本已支配该边；单前驱落地块仍被它们支配。
        let mut arguments = edge.arguments;
        editor.redirect_edge(id, landing, vec![arguments[0]]);
        arguments[0] = editor.block(landing).expect("新落地块").params[0].value;
        let jump = editor.add_edge(landing, edge.to, arguments);
        editor.set_terminator(landing, Term::Jump(jump));
    }
    !edges.is_empty()
}
