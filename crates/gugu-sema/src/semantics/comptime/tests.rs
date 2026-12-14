use super::{ConstKey, ConstantValue, EarlyConstTable, EarlyConstant};

fn entry(key: ConstKey, id: u32) -> EarlyConstant {
    EarlyConstant {
        key,
        id,
        value: ConstantValue::Int(i128::from(id)),
    }
}

#[test]
fn lookup_distinguishes_items_and_expressions_across_shared_modules() {
    let mut table = EarlyConstTable::default();
    assert_eq!(table.item_value(0, 0), None);
    assert_eq!(table.expression_value(0, 7), None);

    table.constants.push(entry(ConstKey::item(0, 7), 0));
    table.constants.push(entry(ConstKey::expression(0, 7), 1));
    table.constants.push(entry(ConstKey::item(1, 7), 2));
    // 同一模块的项与形状分处两段，不能仅比较模块编号。
    table.constants.share();
    table.constants.push(entry(ConstKey::expression(1, 7), 3));
    table.constants.push(entry(ConstKey::expression(1, 9), 4));
    table.verify().expect("前缀和追加区按完整身份排序");

    assert_eq!(table.item_value(0, 7), Some(&ConstantValue::Int(0)));
    assert_eq!(table.expression_value(0, 7), Some(&ConstantValue::Int(1)));
    assert_eq!(table.item_value(1, 7), Some(&ConstantValue::Int(2)));
    assert_eq!(table.expression_value(1, 7), Some(&ConstantValue::Int(3)));
    assert_eq!(table.expression_value(1, 9), Some(&ConstantValue::Int(4)));
    assert_eq!(table.expression_value(0, u32::MAX), None);
    assert_eq!(table.expression_value(0, 9), None);
    assert_eq!(table.expression_value(1, 8), None);
    assert_eq!(table.item_value(1, 9), None);
    assert_eq!(table.item_value(2, 7), None);
}

#[test]
fn ordered_lookup_includes_both_sides_of_the_shared_prefix_boundary() {
    let mut table = EarlyConstTable::default();
    for module in 0..64 {
        if module == 32 {
            table.constants.share();
        }
        let id = 2 * module as u32;
        table.constants.push(entry(ConstKey::item(module, 7), id));
        table
            .constants
            .push(entry(ConstKey::expression(module, 7), id + 1));
    }
    table.verify().expect("共享前缀及当前模块有序");

    for module in [0, 31, 32, 63] {
        let id = 2 * module as i128;
        assert_eq!(table.item_value(module, 7), Some(&ConstantValue::Int(id)));
        assert_eq!(
            table.expression_value(module, 7),
            Some(&ConstantValue::Int(id + 1))
        );
        assert_eq!(table.item_value(module, 6), None);
        assert_eq!(table.expression_value(module, 8), None);
    }
}
