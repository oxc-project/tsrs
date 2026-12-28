use std::path::Path;

use super::{Result, regressions, selection};

// Approximate seconds per item on the 8-vCPU CI runner (medians of five runs with restored projects, 2026-12-28),
// used only to balance shards. Every project and fixture runs in exactly one shard whatever its weight; unlisted
// items get the default.
const PROJECT_SECONDS: &[(&str, u32)] = &[
    ("lobehub", 210),
    ("vscode", 78),
    ("sentry", 66),
    ("mikro-orm", 49),
    ("mui-docs", 49),
    ("t3code-server", 47),
    ("supabase-studio", 44),
    ("opencode-core", 43),
    ("formbricks-web", 39),
    ("cal-diy", 33),
    ("next-packages-next", 21),
    ("next-root", 12),
    ("webpack", 10),
    ("storybook", 10),
    ("xstate-main", 9),
    ("nuxt", 8),
    ("playwright", 8),
    ("typeorm", 8),
    ("drizzle-orm", 7),
    ("Compiler-Unions", 4),
    ("date-fns", 3),
    ("Compiler", 3),
];
const DEFAULT_PROJECT_SECONDS: u32 = 40;
const FIXTURE_SECONDS: &[(&str, u32)] = &[
    ("conditional-instantiation-limit-at", 18),
    ("conditional-instantiation-limit-under", 17),
    ("instantiation-count-call-argument", 20),
    ("instantiation-count-nested-declaration", 13),
];
const DEFAULT_FIXTURE_SECONDS: u32 = 1;

#[derive(Clone, Copy)]
pub(super) struct Shard {
    index: usize,
    count: usize,
}

impl Shard {
    pub(super) fn parse(spec: &str) -> Result<Self> {
        let parsed = spec
            .split_once('/')
            .and_then(|(index, count)| Some((index.parse().ok()?, count.parse().ok()?)));
        match parsed {
            Some((index, count)) if (1..=count).contains(&index) => {
                Ok(Self { index: index - 1, count })
            }
            _ => {
                Err(format!("--shard must be INDEX/COUNT with 1 <= INDEX <= COUNT, not {spec}")
                    .into())
            }
        }
    }

    /// The benchmark projects, or the regression fixtures, that this shard runs, in their usual order.
    ///
    /// Projects and fixtures are split together, longest first onto the least-loaded shard, so a shard that
    /// checks a heavy project runs fewer regression fixtures.
    pub(super) fn names(self, root: &Path, fixtures: bool) -> Result<Vec<String>> {
        let projects = selection(root, "all")?;
        let regressions = regressions::selection(root, "all")?;
        let weight = |table: &[(&str, u32)], default: u32, name: &str| {
            table.iter().find(|(n, _)| *n == name).map_or(default, |&(_, seconds)| seconds)
        };
        let mut items: Vec<(u32, bool, usize)> =
            projects
                .iter()
                .enumerate()
                .map(|(i, name)| (weight(PROJECT_SECONDS, DEFAULT_PROJECT_SECONDS, name), false, i))
                .chain(regressions.iter().enumerate().map(|(i, name)| {
                    (weight(FIXTURE_SECONDS, DEFAULT_FIXTURE_SECONDS, name), true, i)
                }))
                .collect();
        items.sort_by_key(|&(seconds, ..)| std::cmp::Reverse(seconds));
        let names = if fixtures { regressions } else { projects };
        let mut mine = vec![false; names.len()];
        let mut load = vec![0_u32; self.count];
        for (seconds, fixture, i) in items {
            let target = (0..self.count).min_by_key(|&s| (load[s], s)).unwrap_or_default();
            load[target] += seconds;
            if fixture == fixtures {
                mine[i] = target == self.index;
            }
        }
        Ok(names.into_iter().zip(mine).filter_map(|(name, mine)| mine.then_some(name)).collect())
    }
}
