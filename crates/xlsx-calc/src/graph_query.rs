//! Objective read-only queries over a workbook's formula dependency graph.

use std::collections::{BTreeSet, HashSet};

use xlsx_model::{CellRange, CellRef, CellValue, SheetId, Workbook};

use crate::engine::scc_components;
use crate::graph::{DepGraph, NodeKey};

/// One hop returned by [`DepGraph::trace_precedents`] or [`DepGraph::trace_dependents`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphTraceStep {
    pub sheet: SheetId,
    pub cell: CellRef,
    pub depth: u32,
    pub via: (SheetId, CellRef),
}

/// Pure graph-theoretic facts about formulas and their referenced inputs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GraphTopology {
    pub formula_cells: Vec<(SheetId, CellRef)>,
    pub leaf_formulas: Vec<(SheetId, CellRef)>,
    pub referenced_inputs: Vec<(SheetId, CellRef)>,
}

fn sort_key((sheet, cell): &(SheetId, CellRef)) -> (SheetId, u32, u32) {
    (*sheet, cell.row, cell.col)
}

fn is_populated(cell: &xlsx_model::Cell) -> bool {
    cell.formula.is_some() || !matches!(cell.value, CellValue::Empty)
}

impl DepGraph {
    /// Forward ranges directly read by the formula at `(sheet, cell)`.
    pub fn precedent_ranges_of(&self, sheet: SheetId, cell: CellRef) -> &[(SheetId, CellRange)] {
        self.deps
            .get(&NodeKey::new(sheet, cell))
            .map(|entry| entry.edges.as_slice())
            .unwrap_or(&[])
    }

    /// Populated cells directly read by the formula at `(sheet, cell)`, deduplicated and sorted.
    pub fn precedents_of(
        &self,
        wb: &Workbook,
        sheet: SheetId,
        cell: CellRef,
    ) -> Vec<(SheetId, CellRef)> {
        let mut out = BTreeSet::new();
        for &(target_sheet, range) in self.precedent_ranges_of(sheet, cell) {
            let Some(s) = wb.sheet(target_sheet) else {
                continue;
            };
            for (at, c) in s.cells_in_range(range) {
                if is_populated(c) {
                    out.insert((target_sheet, at.row, at.col));
                }
            }
        }
        out.into_iter()
            .map(|(s, r, c)| (s, CellRef::new(r, c)))
            .collect()
    }

    /// Direct formula cells reading `(sheet, cell)`, deduplicated and sorted.
    pub fn dependents_unique_of(&self, sheet: SheetId, cell: CellRef) -> Vec<(SheetId, CellRef)> {
        let mut out: Vec<(SheetId, CellRef)> = self.dependents_of(sheet, cell).collect();
        out.sort_by_key(sort_key);
        out.dedup();
        out
    }

    /// Breadth-first trace of upstream precedents from `start`.
    pub fn trace_precedents(
        &self,
        wb: &Workbook,
        start: (SheetId, CellRef),
        max_depth: u32,
        limit: usize,
    ) -> Vec<GraphTraceStep> {
        let mut out = Vec::new();
        if max_depth == 0 || limit == 0 {
            return out;
        }
        let mut seen: HashSet<(SheetId, u32, u32)> = HashSet::new();
        seen.insert(sort_key(&start));
        let mut frontier = vec![start];
        for depth in 1..=max_depth {
            let mut next = Vec::new();
            for via in frontier {
                for target in self.precedents_of(wb, via.0, via.1) {
                    if !seen.insert(sort_key(&target)) {
                        continue;
                    }
                    out.push(GraphTraceStep {
                        sheet: target.0,
                        cell: target.1,
                        depth,
                        via,
                    });
                    if out.len() >= limit {
                        return out;
                    }
                    next.push(target);
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        out
    }

    /// Breadth-first trace of downstream formula dependents from `start`.
    pub fn trace_dependents(
        &self,
        start: (SheetId, CellRef),
        max_depth: u32,
        limit: usize,
    ) -> Vec<GraphTraceStep> {
        let mut out = Vec::new();
        if max_depth == 0 || limit == 0 {
            return out;
        }
        let mut seen: HashSet<(SheetId, u32, u32)> = HashSet::new();
        seen.insert(sort_key(&start));
        let mut frontier = vec![start];
        for depth in 1..=max_depth {
            let mut next = Vec::new();
            for via in frontier {
                for target in self.dependents_unique_of(via.0, via.1) {
                    if !seen.insert(sort_key(&target)) {
                        continue;
                    }
                    out.push(GraphTraceStep {
                        sheet: target.0,
                        cell: target.1,
                        depth,
                        via,
                    });
                    if out.len() >= limit {
                        return out;
                    }
                    next.push(target);
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        out
    }

    /// All circular strongly connected components in deterministic order.
    pub fn cycles(&self) -> Vec<Vec<(SheetId, CellRef)>> {
        scc_components(self)
    }

    /// Objective topology: formula cells, zero-out-degree leaf formulas, and referenced non-formula inputs.
    pub fn topology(&self, wb: &Workbook) -> GraphTopology {
        let mut formula_keys: Vec<NodeKey> = self.deps.keys().copied().collect();
        formula_keys.sort_unstable();

        let mut formula_cells = Vec::with_capacity(formula_keys.len());
        let mut leaf_formulas = Vec::new();
        let mut inputs: BTreeSet<(SheetId, u32, u32)> = BTreeSet::new();

        for node in &formula_keys {
            let cell = node.cell();
            formula_cells.push((node.sheet, cell));
            if self.dependents_of(node.sheet, cell).next().is_none() {
                leaf_formulas.push((node.sheet, cell));
            }
            if let Some(entry) = self.deps.get(node) {
                for &(target_sheet, range) in &entry.edges {
                    let Some(s) = wb.sheet(target_sheet) else {
                        continue;
                    };
                    for (at, c) in s.cells_in_range(range) {
                        if c.formula.is_none() && !matches!(c.value, CellValue::Empty) {
                            inputs.insert((target_sheet, at.row, at.col));
                        }
                    }
                }
            }
        }

        let referenced_inputs = inputs
            .into_iter()
            .map(|(s, r, c)| (s, CellRef::new(r, c)))
            .collect();

        GraphTopology {
            formula_cells,
            leaf_formulas,
            referenced_inputs,
        }
    }
}

#[cfg(test)]
mod tests {
    use xlsx_model::{Cell, CellRef, CellValue, Sheet, SheetId, Workbook};

    use crate::graph::DepGraph;

    fn sample_wb() -> Workbook {
        let mut s = Sheet::new("Sheet1");
        s.set_cell(
            CellRef::parse_a1("A1").unwrap(),
            Cell {
                value: CellValue::Number { value: 10.0 },
                formula: None,
                style: None,
            },
        );
        s.set_cell(
            CellRef::parse_a1("B1").unwrap(),
            Cell {
                value: CellValue::Empty,
                formula: Some("A1*2".to_owned()),
                style: None,
            },
        );
        s.set_cell(
            CellRef::parse_a1("C1").unwrap(),
            Cell {
                value: CellValue::Empty,
                formula: Some("B1+5".to_owned()),
                style: None,
            },
        );
        Workbook {
            sheets: vec![s],
            ..Workbook::default()
        }
    }

    #[test]
    fn trace_precedents_dependents_and_topology() {
        let wb = sample_wb();
        let g = DepGraph::build(&wb);
        let s = SheetId(0);
        let a1 = CellRef::parse_a1("A1").unwrap();
        let b1 = CellRef::parse_a1("B1").unwrap();
        let c1 = CellRef::parse_a1("C1").unwrap();

        let up = g.trace_precedents(&wb, (s, c1), 5, 100);
        assert_eq!(up.len(), 2);
        assert_eq!((up[0].cell, up[0].depth, up[0].via), (b1, 1, (s, c1)));
        assert_eq!((up[1].cell, up[1].depth, up[1].via), (a1, 2, (s, b1)));

        let down = g.trace_dependents((s, a1), 5, 100);
        assert_eq!(down.len(), 2);
        assert_eq!((down[0].cell, down[0].depth, down[0].via), (b1, 1, (s, a1)));
        assert_eq!((down[1].cell, down[1].depth, down[1].via), (c1, 2, (s, b1)));

        let topo = g.topology(&wb);
        assert_eq!(topo.referenced_inputs, vec![(s, a1)]);
        assert_eq!(topo.leaf_formulas, vec![(s, c1)]);
        assert!(g.cycles().is_empty());
    }
}
