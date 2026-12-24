//! Derive the visible rows and the exact executable subset from one snapshot.
//! Paths are sorted component-wise, so a directory and all its descendants
//! occupy a contiguous range even when the view is filtered.
use super::*;
use dualpane_core::mark;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReviewKind {
    New,
    Create,
    Modified,
    Identical,
    Folder,
    Conflict,
    DestinationOnly,
    Trash,
}

impl ReviewKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::New => tr("Copy new"),
            Self::Create => tr("Create folder"),
            Self::Modified => tr("Replace"),
            Self::Identical => tr("Identical"),
            Self::Folder => tr("Folder"),
            Self::Conflict => tr("Conflict"),
            Self::DestinationOnly => tr("Keep"),
            Self::Trash => tr("Move to Trash"),
        }
    }

    fn classify(entry: &CompareEntry, direction: SyncDirection, mirror: bool) -> Self {
        let (source, dest) = sides(entry, direction);
        match (source, dest) {
            (Some(src), Some(dst)) if src.kind != dst.kind => Self::Conflict,
            (Some(src), _)
                if !matches!(
                    src.kind,
                    EntryKind::File | EntryKind::Directory | EntryKind::Symlink
                ) =>
            {
                Self::Conflict
            }
            (Some(_), Some(_)) if entry.status == CompareStatus::Same => Self::Identical,
            (Some(_), Some(_)) => Self::Modified,
            (Some(src), None) if src.kind == EntryKind::Directory => Self::Create,
            (Some(_), None) => Self::New,
            (None, _) if mirror => Self::Trash,
            _ => Self::DestinationOnly,
        }
    }
}

fn sides(e: &CompareEntry, dir: SyncDirection) -> (Option<&Metadata>, Option<&Metadata>) {
    match dir {
        SyncDirection::LeftToRight => (e.left.as_ref(), e.right.as_ref()),
        SyncDirection::RightToLeft => (e.right.as_ref(), e.left.as_ref()),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Filter {
    Changes,
    All,
    New,
    Modified,
    Identical,
    Conflicts,
    DestinationOnly,
}
impl Filter {
    pub const OPTIONS: [(Self, &'static str); 7] = [
        (Self::Changes, mark("Changes")),
        (Self::All, mark("All items")),
        (Self::New, mark("New")),
        (Self::Modified, mark("Modified")),
        (Self::Identical, mark("Identical")),
        (Self::Conflicts, mark("Conflicts")),
        (Self::DestinationOnly, mark("Destination only")),
    ];
    pub fn includes(self, row: &Row) -> bool {
        use ReviewKind::*;
        match self {
            Self::Changes => row.total > 0,
            Self::All => true,
            Self::New => matches!(row.kind, New | Create),
            Self::Modified => row.kind == Modified,
            Self::Identical => row.kind == Identical,
            Self::Conflicts => row.kind == Conflict,
            Self::DestinationOnly => matches!(row.kind, DestinationOnly | Trash),
        }
    }
}

pub struct Row {
    pub kind: ReviewKind,
    pub selected: usize,
    pub total: usize,
    parent: Option<usize>,
    end: usize,
    // A folder's check state is derived from its selectable children.
    pub unit: bool,
    checked: bool,
}
impl Row {
    pub fn full(&self) -> bool {
        self.total > 0 && self.selected == self.total
    }
    pub fn partial(&self) -> bool {
        self.selected > 0 && !self.full()
    }
}

#[derive(Default, Debug)]
pub struct Totals {
    pub new: usize,
    pub replacements: usize,
    pub trash: usize,
    pub conflicts: usize,
    pub bytes: u64,
}
impl Totals {
    pub fn changes(&self) -> usize {
        self.new + self.replacements + self.trash
    }
}

pub struct Review {
    plan: SyncPlan,
    pub rows: Vec<Row>,
}

impl Review {
    pub fn new(
        left: VPath,
        right: VPath,
        mut entries: Vec<CompareEntry>,
        direction: SyncDirection,
        mirror: bool,
        verified: bool,
        exclusions: Exclusions,
    ) -> Result<Self, String> {
        entries.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        let mut rows: Vec<Row> = Vec::with_capacity(entries.len());
        let mut stack: Vec<usize> = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            let path = &e.relative_path;
            if path.as_os_str().is_empty()
                || path
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err(tr("Comparison contains an invalid relative path").into());
            }
            while let Some(&j) = stack.last() {
                if path.starts_with(&entries[j].relative_path) {
                    break;
                }
                rows[j].end = i;
                stack.pop();
            }
            rows.push(Row {
                kind: ReviewKind::Identical,
                selected: 0,
                total: 0,
                parent: stack.last().copied(),
                end: i + 1,
                unit: false,
                checked: false,
            });
            if e.left
                .iter()
                .chain(&e.right)
                .any(|meta| meta.kind == EntryKind::Directory)
            {
                rows[i].end = entries.len();
                stack.push(i);
            }
        }
        let plan = SyncPlan {
            left,
            right,
            entries,
            direction,
            verified,
            actions: Vec::new(),
            exclusions,
        };
        let mut review = Self { plan, rows };
        review.configure(direction, mirror);
        Ok(review)
    }

    pub fn snapshot(&self) -> &SyncPlan {
        &self.plan
    }

    pub fn configure(&mut self, direction: SyncDirection, mirror: bool) {
        let switched = self.plan.direction != direction;
        self.plan.direction = direction;
        for (i, entry) in self.plan.entries.iter().enumerate() {
            let conflict = self.rows[i]
                .parent
                .is_some_and(|p| self.rows[p].kind == ReviewKind::Conflict);
            let row = &mut self.rows[i];
            let kind = if conflict {
                ReviewKind::Conflict
            } else {
                ReviewKind::classify(entry, direction, mirror)
            };
            if switched || row.kind != kind {
                row.checked = true;
            }
            row.kind = kind;
            row.unit = false;
            row.total = 0;
        }
        // Block operations through a file/folder conflict, even if its parent
        // is unchecked. Existing shared folders group their changed children.
        for i in (0..self.rows.len()).rev() {
            let row = &mut self.rows[i];
            if row.total == 0
                && !matches!(
                    row.kind,
                    ReviewKind::Identical | ReviewKind::Folder | ReviewKind::DestinationOnly
                )
                && !(row.kind == ReviewKind::Trash && self.plan.entries[i].protected)
            {
                row.unit = true;
                row.total = 1;
            }
            let total = row.total;
            let changed = row.kind != ReviewKind::Identical;
            if let Some(parent) = row.parent {
                let parent = &mut self.rows[parent];
                parent.total += total;
                if changed && parent.kind == ReviewKind::Identical {
                    parent.kind = ReviewKind::Folder;
                }
            }
        }
        self.recount();
    }

    fn recount(&mut self) {
        for row in &mut self.rows {
            row.selected = usize::from(row.unit && row.checked);
        }
        for i in (0..self.rows.len()).rev() {
            if let Some(parent) = self.rows[i].parent {
                self.rows[parent].selected += self.rows[i].selected;
            }
        }
    }

    pub fn set_checked(&mut self, index: usize, checked: bool) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let end = row.end;
        for child in &mut self.rows[index..end] {
            child.checked = checked;
        }
        self.recount();
    }

    pub fn set_filter_checked(&mut self, filter: Filter, checked: bool) {
        // Bulk selection only changes visible units. Structural prerequisites
        // are derived later, independent of which filter is displayed.
        for row in &mut self.rows {
            if row.unit && filter.includes(row) {
                row.checked = checked;
            }
        }
        self.recount();
    }

    fn actions(&self) -> impl Iterator<Item = (usize, SyncActionKind)> + '_ {
        let mut covered = 0;
        self.rows.iter().enumerate().filter_map(move |(i, row)| {
            if i < covered || row.selected == 0 {
                return None;
            }
            let kind = match row.kind {
                ReviewKind::Create => SyncActionKind::CreateDirectory,
                ReviewKind::New => SyncActionKind::Copy,
                ReviewKind::Modified => SyncActionKind::Replace,
                ReviewKind::Conflict => SyncActionKind::Blocked,
                ReviewKind::Trash if row.full() && !self.plan.entries[i].protected => {
                    covered = row.end;
                    SyncActionKind::Trash
                }
                _ => return None,
            };
            Some((i, kind))
        })
    }

    pub fn totals(&self) -> Totals {
        let mut totals = Totals::default();
        for (i, kind) in self.actions() {
            match kind {
                SyncActionKind::Copy | SyncActionKind::CreateDirectory => totals.new += 1,
                SyncActionKind::Replace => totals.replacements += 1,
                SyncActionKind::Trash => totals.trash += 1,
                SyncActionKind::Blocked => totals.conflicts += 1,
            }
            // Replacements stage a full copy while the original is retained.
            if matches!(kind, SyncActionKind::Copy | SyncActionKind::Replace)
                && let (Some(source), _) = sides(&self.plan.entries[i], self.plan.direction)
                && source.kind == EntryKind::File
            {
                totals.bytes = totals.bytes.saturating_add(source.size);
            }
        }
        totals
    }

    pub fn into_plan(mut self) -> SyncPlan {
        let mut writes = Vec::new();
        let mut trash = Vec::new();
        for (i, kind) in self.actions() {
            let e = &self.plan.entries[i];
            let (source, destination) = sides(e, self.plan.direction);
            let action = SyncAction {
                relative_path: e.relative_path.clone(),
                kind,
                source: source.cloned(),
                destination: destination.cloned(),
            };
            if kind == SyncActionKind::Trash {
                trash.push(action);
            } else {
                writes.push(action);
            }
        }
        // Never start mirror removals if a copy or replacement fails.
        writes.extend(trash);
        self.plan.actions = writes;
        self.plan
    }
}
