use std::collections::BTreeSet;

use crate::map::model::{Coverage, SourceCoverage, State, UnclaimedUnit};

pub const UNCLAIMED_LISTED: usize = 200;

/// Line-weighted coverage over every non-test unit the map knows: a unit's own non-blank lines count
/// as covered when an entry claims it. Computed from claims, never from what an agent reports.
pub fn compute(state: &State) -> Coverage {
    let mut coverage = Coverage::default();
    let mut file_level = BTreeSet::new();
    let mut unclaimed = Vec::new();

    for unit in state.units.values() {
        let lines = u64::from(unit.lines);
        let source = coverage
            .per_source
            .entry(unit.source.clone())
            .or_insert_with(SourceCoverage::default);
        source.total_lines += lines;
        coverage.total_lines += lines;

        if unit.file_level {
            file_level.insert(format!("{}:{}", unit.source, unit.path));
        }

        if unit.entry.is_some() {
            source.claimed_lines += lines;
            coverage.claimed_lines += lines;
        } else if unit.lines > 0 {
            unclaimed.push(UnclaimedUnit {
                id: unit.id.clone(),
                lines: unit.lines,
                reason: unit
                    .leftover
                    .map(|l| l.describe().to_string())
                    .unwrap_or_else(|| "not assigned yet".into()),
            });
        }
    }

    unclaimed.sort_by(|a, b| b.lines.cmp(&a.lines).then(a.id.cmp(&b.id)));
    unclaimed.truncate(UNCLAIMED_LISTED);

    coverage.percent = if coverage.total_lines == 0 {
        0.0
    } else {
        (coverage.claimed_lines as f64 * 1000.0 / coverage.total_lines as f64).round() / 10.0
    };
    coverage.unclaimed = unclaimed;
    coverage.file_level_files = file_level.into_iter().collect();
    coverage
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::candidates::LeftoverKind;
    use crate::map::model::{UnitRecord, UnitState};
    use crate::parse::units::UnitKind;

    fn unit(id: &str, source: &str, lines: u32, entry: Option<&str>) -> UnitRecord {
        UnitRecord {
            id: id.into(),
            source: source.into(),
            path: format!("{id}.kt"),
            name: id.into(),
            qualified: id.into(),
            kind: UnitKind::Function,
            start_line: 1,
            end_line: 1,
            lines,
            fingerprint: "f".into(),
            written_fingerprint: None,
            entry: entry.map(Into::into),
            state: UnitState::Grey,
            leftover: None,
            deprecated: false,
            file_level: false,
        }
    }

    #[test]
    fn weights_by_lines_per_source_and_lists_gaps() {
        let mut state = State::new();
        state.units.insert("a".into(), unit("a", "api", 30, Some("x")));
        state.units.insert("b".into(), unit("b", "api", 10, None));
        let mut dead = unit("c", "ios", 60, None);
        dead.leftover = Some(LeftoverKind::FileLevel);
        dead.file_level = true;
        state.units.insert("c".into(), dead);

        let coverage = compute(&state);

        assert_eq!(coverage.total_lines, 100);
        assert_eq!(coverage.claimed_lines, 30);
        assert_eq!(coverage.percent, 30.0);
        assert_eq!(coverage.per_source["api"].claimed_lines, 30);
        assert_eq!(coverage.unclaimed[0].id, "c");
        assert_eq!(coverage.unclaimed[0].reason, "file-level only (no grammar)");
        assert_eq!(coverage.file_level_files, vec!["ios:c.kt"]);
    }

    #[test]
    fn empty_map_is_zero_not_nan() {
        assert_eq!(compute(&State::new()).percent, 0.0);
    }
}
