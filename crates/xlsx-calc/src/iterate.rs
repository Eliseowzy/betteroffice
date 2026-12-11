//! Iterative fixed-point solver policy and helpers for circular formula components.

use xlsx_model::CellValue;

/// How circular formula components are handled when `Workbook::iterate` is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum IterationPolicy {
    #[default]
    PreserveCache,
    Converge {
        max_iterations: Option<u32>,
        max_change: Option<f64>,
        from_zero: bool,
    },
}

/// Options for recalculation entrypoints.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RecalcOptions {
    pub now_serial: Option<f64>,
    pub rand_seed: Option<u32>,
    pub iteration: IterationPolicy,
}

pub(crate) fn value_delta(before: &CellValue, after: &CellValue) -> f64 {
    match (before, after) {
        (CellValue::Number { value: a }, CellValue::Number { value: b }) => {
            if a == b || (a.is_nan() && b.is_nan()) {
                0.0
            } else if a.is_finite() && b.is_finite() {
                (a - b).abs()
            } else {
                f64::INFINITY
            }
        }
        (a, b) if a == b => 0.0,
        _ => f64::INFINITY,
    }
}

pub(crate) fn iteration_limits(
    wb_count: u32,
    wb_delta: f64,
    max_iterations: Option<u32>,
    max_change: Option<f64>,
) -> (u32, f64, f64) {
    let limit = max_iterations.unwrap_or(wb_count).max(1);
    let wb_tol = if wb_delta.is_finite() && wb_delta > 0.0 {
        wb_delta
    } else {
        0.001
    };
    let stop_tol = match max_change {
        Some(tol) if tol.is_finite() && tol > 0.0 => tol,
        _ => wb_tol.min(1e-12),
    };
    let converge_tol = match max_change {
        Some(tol) if tol.is_finite() && tol > 0.0 => tol,
        _ => wb_tol.max(stop_tol),
    };
    (limit, stop_tol, converge_tol)
}

#[cfg(test)]
mod tests {
    use xlsx_model::{Cell, CellRef, CellValue, Sheet, SheetId, Workbook};

    use crate::{IterationPolicy, RecalcOptions, rebuild_and_recalc_all_with_options};

    fn cycle_workbook() -> Workbook {
        let mut sheet = Sheet::new("Sheet1");
        sheet.set_cell(
            CellRef::parse_a1("A1").unwrap(),
            Cell {
                value: CellValue::Number { value: 0.0 },
                formula: Some("A2*0.5+1".to_owned()),
                style: None,
            },
        );
        sheet.set_cell(
            CellRef::parse_a1("A2").unwrap(),
            Cell {
                value: CellValue::Number { value: 0.0 },
                formula: Some("A1".to_owned()),
                style: None,
            },
        );
        sheet.set_cell(
            CellRef::parse_a1("A3").unwrap(),
            Cell {
                value: CellValue::Empty,
                formula: Some("A2*10".to_owned()),
                style: None,
            },
        );
        Workbook {
            iterate: true,
            iterate_count: 100,
            iterate_delta: 1e-10,
            sheets: vec![sheet],
            ..Workbook::default()
        }
    }

    #[test]
    fn iterative_cycle_converges_and_updates_downstream() {
        let mut wb = cycle_workbook();
        let (_, result) = rebuild_and_recalc_all_with_options(
            &mut wb,
            None,
            RecalcOptions {
                iteration: IterationPolicy::Converge {
                    max_iterations: None,
                    max_change: None,
                    from_zero: false,
                },
                ..RecalcOptions::default()
            },
        );
        assert!(result.converged);
        assert!(result.iterations > 1);
        assert!(result.unconverged_cells.is_empty());
        let sheet = SheetId(0);
        let a1 = match &wb.sheets[0]
            .cell(CellRef::parse_a1("A1").unwrap())
            .unwrap()
            .value
        {
            CellValue::Number { value } => *value,
            other => panic!("expected number, got {other:?}"),
        };
        let a3 = match &wb.sheets[0]
            .cell(CellRef::parse_a1("A3").unwrap())
            .unwrap()
            .value
        {
            CellValue::Number { value } => *value,
            other => panic!("expected number, got {other:?}"),
        };
        assert!((a1 - 2.0).abs() < 1e-9, "a1={a1}");
        assert!((a3 - 20.0).abs() < 1e-8, "a3={a3}, sheet={sheet:?}");
    }

    #[test]
    fn iterative_cycle_reports_non_convergence_when_capped() {
        let mut wb = cycle_workbook();
        let (_, result) = rebuild_and_recalc_all_with_options(
            &mut wb,
            None,
            RecalcOptions {
                iteration: IterationPolicy::Converge {
                    max_iterations: Some(2),
                    max_change: Some(1e-12),
                    from_zero: true,
                },
                ..RecalcOptions::default()
            },
        );
        assert!(!result.converged);
        assert_eq!(result.iterations, 2);
        assert_eq!(result.unconverged_cells.len(), 2);
    }
}
