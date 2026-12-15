//! 具体体变换必须保留分配计划所引用的语句和出口编号。
use super::super::placement::PlacementWorldV1;
use super::GBlock;

// 具体体仍按 generic GIR 的语句号和出口块号读取 placement。
// finish 会按原块序压紧编号。只放弃会挪动这些位置的编辑，不能拿
// 旧计划解释另一个语句或把本应在正常出口的动作放在异常出口。
pub(super) fn preserved(blocks: &[Option<GBlock>], world: &PlacementWorldV1, body: u32) -> bool {
    let start = world.allocs.partition_point(|site| site.body < body);
    let sites = &world.allocs[start..];
    if sites.first().is_none_or(|site| site.body != body) {
        return true;
    }
    let region = world.regions.partition_point(|plan| plan.body < body);
    let last_exit = world.regions[region..]
        .iter()
        .take_while(|plan| plan.body == body)
        .flat_map(|plan| &plan.exits)
        .map(|exit| exit.block as usize)
        .max();
    if let Some(last) = last_exit
        && blocks
            .get(..=last)
            .is_none_or(|prefix| prefix.iter().any(Option::is_none))
    {
        return false;
    }

    // 分配点已经按语句编号排序；编辑器保留被选语句的原始下标。
    let mut order = blocks.iter().flatten().flat_map(|block| &block.statements);
    let mut next = 0;
    for site in sites.iter().take_while(|site| site.body == body) {
        let index = site.statement as usize;
        if index >= next {
            if order.nth(index - next) != Some(&index) {
                return false;
            }
            next = index + 1;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::ProofStatus;
    use crate::gir::body::{ScopeId, SourceInfo, Terminator};
    use crate::gir::placement::{AllocPlacement, PlacementKind, RegionExit, RegionPlan};
    use crate::hir::Location;

    fn block(statements: &[usize]) -> GBlock {
        GBlock {
            statements: statements.to_vec(),
            source: SourceInfo {
                location: Location {
                    source: 0,
                    start: 0,
                    end: 1,
                    expansion: 0,
                },
                scope: ScopeId(0),
            },
            terminator: Terminator::Return,
            cleanup: false,
        }
    }

    #[test]
    fn placement_checks_original_positions_without_pinning_the_whole_body() {
        let mut world = PlacementWorldV1::empty();
        world.allocs.push(AllocPlacement {
            body: 1,
            statement: 1,
            kind: PlacementKind::TurnRegion,
            proof: ProofStatus::Proved,
            export: 0,
            region: Some(0),
        });
        world.regions.push(RegionPlan {
            body: 1,
            region: 0,
            allocations: 1,
            export: 0,
            exits: vec![RegionExit {
                block: 2,
                transfer: false,
            }],
        });
        let mut blocks = [
            Some(block(&[0])),
            Some(block(&[])),
            Some(block(&[1, 2])),
            Some(block(&[3])),
        ];
        assert!(preserved(&blocks, &world, 1));
        blocks[3] = None; // 删除末尾不影响任何已记录的站点。
        assert!(preserved(&blocks, &world, 1));
        blocks[1] = None; // 即使没有移动语句，也不能把出口从 2 压紧到 1。
        assert!(!preserved(&blocks, &world, 1));
        assert!(preserved(&blocks, &world, 0));
        assert!(preserved(&blocks, &world, 2));
        blocks[1] = Some(block(&[]));
        blocks[2] = Some(block(&[2, 1]));
        assert!(!preserved(&blocks, &world, 1));
        blocks[2] = Some(block(&[1, 2]));
        blocks[0] = Some(block(&[0, 3]));
        assert!(!preserved(&blocks, &world, 1));
        blocks[0] = Some(block(&[]));
        assert!(!preserved(&blocks, &world, 1));
    }
}
