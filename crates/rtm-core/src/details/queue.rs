//! Pure scheduling, prioritization, caching and eviction state machine for
//! [`super::DetailsWorker`].

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

use crate::model::{FileInfo, ProcessDetails, ProcessKey, Signature};

use super::process_info::CheapFacts;

/// Next unit of work selected by [`WorkScheduler::pop_next`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkItem {
    Stage1(ProcessKey),
    Stage2 {
        path_key: Arc<str>,
        image_path: Arc<str>,
    },
    Stage3 {
        path_key: Arc<str>,
        image_path: Arc<str>,
    },
}

enum PathStage {
    QueuedStage2,
    InFlightStage2,
    QueuedStage3(Arc<FileInfo>),
    InFlightStage3(Arc<FileInfo>),
    Done(Arc<FileInfo>),
}

struct PathRecord {
    original_path: Arc<str>,
    users: HashSet<ProcessKey>,
    stage: PathStage,
}

struct ProcessRecord {
    image_path: Option<Arc<str>>,
    command_line: Option<Arc<str>>,
    package_full_name: Option<Arc<str>>,
    path_key: Option<Arc<str>>,
}

/// Manages queued work across all three stages, per-path [`FileInfo`] sharing,
/// priority ordering, and eviction of exited processes.
pub(crate) struct WorkScheduler {
    alive: HashSet<ProcessKey>,
    /// Priority rank of visible/preferred keys (smaller = higher priority).
    priority_rank: HashMap<ProcessKey, usize>,
    stage1: VecDeque<ProcessKey>,
    stage2: VecDeque<Arc<str>>,
    stage3: VecDeque<Arc<str>>,
    processes: HashMap<ProcessKey, ProcessRecord>,
    paths: HashMap<Arc<str>, PathRecord>,
    /// Consecutive stage-1/2 jobs handed out while stage-3 work was waiting.
    earlier_since_stage3: u32,
    /// Stage 3 (signature verification) only runs while enabled; it loads crypto and
    /// catalog databases, so it stays off unless a signature is actually shown.
    signatures_enabled: bool,
}

/// After this many consecutive earlier-stage jobs, one waiting stage-3 job runs.
const STAGE3_FAIRNESS_INTERVAL: u32 = 8;

impl WorkScheduler {
    pub(crate) fn new() -> Self {
        Self {
            alive: HashSet::new(),
            priority_rank: HashMap::new(),
            stage1: VecDeque::new(),
            stage2: VecDeque::new(),
            stage3: VecDeque::new(),
            processes: HashMap::new(),
            paths: HashMap::new(),
            earlier_since_stage3: 0,
            signatures_enabled: false,
        }
    }

    /// Enables or disables stage 3. Queued stage-3 work is kept while disabled and resumes
    /// when enabled again.
    pub(crate) fn set_signatures_enabled(&mut self, enabled: bool) {
        self.signatures_enabled = enabled;
    }

    /// Returns `true` while stage-3 work is allowed to run.
    pub(crate) fn signatures_enabled(&self) -> bool {
        self.signatures_enabled
    }

    /// Synchronizes the alive process set: queues newly arrived keys for stage 1 and
    /// evicts keys no longer alive along with their unreferenced cached file info.
    ///
    /// Returns the list of evicted keys and whether new work was queued.
    pub(crate) fn sync(&mut self, alive_slice: &[ProcessKey]) -> (Vec<ProcessKey>, bool) {
        let mut next_alive = HashSet::with_capacity(alive_slice.len());
        let mut added = false;

        for &key in alive_slice {
            if next_alive.insert(key) && !self.alive.contains(&key) {
                self.stage1.push_back(key);
                added = true;
            }
        }

        let mut evicted = Vec::new();
        for &old_key in &self.alive {
            if !next_alive.contains(&old_key) {
                evicted.push(old_key);
            }
        }

        if !evicted.is_empty() {
            for &key in &evicted {
                self.priority_rank.remove(&key);
                if let Some(rec) = self.processes.remove(&key)
                    && let Some(path_key) = rec.path_key
                    && let Some(path_rec) = self.paths.get_mut(&path_key)
                {
                    path_rec.users.remove(&key);
                    if path_rec.users.is_empty() {
                        self.paths.remove(&path_key);
                    }
                }
            }

            self.stage1.retain(|k| next_alive.contains(k));
            self.stage2.retain(|p| self.paths.contains_key(p));
            self.stage3.retain(|p| self.paths.contains_key(p));
        }

        self.alive = next_alive;
        (evicted, added)
    }

    /// Moves `keys` to the front of every stage, preserving their given order.
    pub(crate) fn prioritize(&mut self, keys: &[ProcessKey]) {
        self.priority_rank.clear();
        for (idx, &key) in keys.iter().enumerate() {
            // Keep the first (highest-priority) index if a caller passes duplicates.
            self.priority_rank.entry(key).or_insert(idx);
        }
    }

    /// Returns `true` if there is any queued work in stage 1, 2, or 3.
    #[cfg(test)]
    pub(crate) fn has_work(&self) -> bool {
        !self.stage1.is_empty() || !self.stage2.is_empty() || !self.stage3.is_empty()
    }

    /// Pops the highest-priority work item: stage 1 before stage 2 before stage 3, and
    /// prioritized keys first within each stage. To keep signatures from starving under a
    /// continuous stream of earlier-stage work, one stage-3 job runs after every
    /// [`STAGE3_FAIRNESS_INTERVAL`] consecutive earlier-stage jobs while stage 3 is waiting.
    pub(crate) fn pop_next(&mut self) -> Option<WorkItem> {
        if self.earlier_since_stage3 >= STAGE3_FAIRNESS_INTERVAL
            && let Some(item) = self.pop_stage3()
        {
            return Some(item);
        }

        let earlier = self.pop_stage1_item().or_else(|| self.pop_stage2());
        if let Some(item) = earlier {
            if self.stage3.is_empty() {
                self.earlier_since_stage3 = 0;
            } else {
                self.earlier_since_stage3 = self.earlier_since_stage3.saturating_add(1);
            }
            return Some(item);
        }

        self.pop_stage3()
    }

    fn pop_stage1_item(&mut self) -> Option<WorkItem> {
        self.pop_stage1().map(WorkItem::Stage1)
    }

    /// Stage 2: per unique lower-cased image path.
    fn pop_stage2(&mut self) -> Option<WorkItem> {
        while let Some(path_key) = self.pop_path_queue(true) {
            if let Some(rec) = self.paths.get_mut(&path_key)
                && matches!(rec.stage, PathStage::QueuedStage2)
            {
                rec.stage = PathStage::InFlightStage2;
                return Some(WorkItem::Stage2 {
                    path_key,
                    image_path: Arc::clone(&rec.original_path),
                });
            }
        }
        None
    }

    /// Stage 3: per unique lower-cased image path.
    fn pop_stage3(&mut self) -> Option<WorkItem> {
        if !self.signatures_enabled {
            return None;
        }
        while let Some(path_key) = self.pop_path_queue(false) {
            if let Some(rec) = self.paths.get_mut(&path_key)
                && let PathStage::QueuedStage3(info) = &rec.stage
            {
                let info = Arc::clone(info);
                rec.stage = PathStage::InFlightStage3(info);
                self.earlier_since_stage3 = 0;
                return Some(WorkItem::Stage3 {
                    path_key,
                    image_path: Arc::clone(&rec.original_path),
                });
            }
        }
        None
    }

    /// Records the result of stage 1 for `key` and returns the published details if the
    /// process is still alive.
    pub(crate) fn finish_stage1(
        &mut self,
        key: ProcessKey,
        facts: CheapFacts,
    ) -> Option<(ProcessKey, Arc<ProcessDetails>)> {
        if !self.alive.contains(&key) {
            return None;
        }

        let CheapFacts {
            image_path,
            command_line,
            package_full_name,
        } = facts;

        let Some(path) = image_path else {
            self.processes.insert(
                key,
                ProcessRecord {
                    image_path: None,
                    command_line: command_line.clone(),
                    package_full_name: package_full_name.clone(),
                    path_key: None,
                },
            );
            let details = Arc::new(ProcessDetails {
                image_path: None,
                command_line,
                file_info: None,
                package_full_name,
                complete: true,
            });
            return Some((key, details));
        };

        let path_key: Arc<str> = Arc::from(path.to_lowercase());
        self.processes.insert(
            key,
            ProcessRecord {
                image_path: Some(Arc::clone(&path)),
                command_line: command_line.clone(),
                package_full_name: package_full_name.clone(),
                path_key: Some(Arc::clone(&path_key)),
            },
        );

        let (file_info, complete) = if let Some(rec) = self.paths.get_mut(&path_key) {
            rec.users.insert(key);
            match &rec.stage {
                PathStage::QueuedStage2 | PathStage::InFlightStage2 => (None, false),
                PathStage::QueuedStage3(info) | PathStage::InFlightStage3(info) => {
                    (Some(Arc::clone(info)), false)
                }
                PathStage::Done(info) => (Some(Arc::clone(info)), true),
            }
        } else {
            let mut users = HashSet::new();
            users.insert(key);
            self.paths.insert(
                Arc::clone(&path_key),
                PathRecord {
                    original_path: Arc::clone(&path),
                    users,
                    stage: PathStage::QueuedStage2,
                },
            );
            self.stage2.push_back(path_key);
            (None, false)
        };

        let details = Arc::new(ProcessDetails {
            image_path: Some(path),
            command_line,
            file_info,
            package_full_name,
            complete,
        });
        Some((key, details))
    }

    /// Records stage 2 [`FileInfo`] for `path_key`, queues stage 3, and returns updated
    /// [`ProcessDetails`] for every alive process running that image.
    pub(crate) fn finish_stage2(
        &mut self,
        path_key: &Arc<str>,
        info: Arc<FileInfo>,
    ) -> Vec<(ProcessKey, Arc<ProcessDetails>)> {
        let Some(rec) = self.paths.get_mut(path_key) else {
            return Vec::new();
        };
        if rec.users.is_empty() {
            self.paths.remove(path_key);
            return Vec::new();
        }

        rec.stage = PathStage::QueuedStage3(Arc::clone(&info));
        self.stage3.push_back(Arc::clone(path_key));

        let mut updates = Vec::with_capacity(rec.users.len());
        for &key in &rec.users {
            if let Some(proc_rec) = self.processes.get(&key) {
                updates.push((
                    key,
                    Arc::new(ProcessDetails {
                        image_path: proc_rec.image_path.clone(),
                        command_line: proc_rec.command_line.clone(),
                        file_info: Some(Arc::clone(&info)),
                        package_full_name: proc_rec.package_full_name.clone(),
                        complete: false,
                    }),
                ));
            }
        }
        updates
    }

    /// Records stage 2 [`FileInfo`] for `path_key` and finishes the path immediately,
    /// skipping stage 3 (used for images on remote drives). Returns the completed
    /// [`ProcessDetails`] for every alive process running that image.
    pub(crate) fn finish_without_stage3(
        &mut self,
        path_key: &Arc<str>,
        info: Arc<FileInfo>,
    ) -> Vec<(ProcessKey, Arc<ProcessDetails>)> {
        let Some(rec) = self.paths.get_mut(path_key) else {
            return Vec::new();
        };
        if rec.users.is_empty() {
            self.paths.remove(path_key);
            return Vec::new();
        }
        rec.stage = PathStage::Done(Arc::clone(&info));

        let mut updates = Vec::with_capacity(rec.users.len());
        for &key in &rec.users {
            if let Some(proc_rec) = self.processes.get(&key) {
                updates.push((
                    key,
                    Arc::new(ProcessDetails {
                        image_path: proc_rec.image_path.clone(),
                        command_line: proc_rec.command_line.clone(),
                        file_info: Some(Arc::clone(&info)),
                        package_full_name: proc_rec.package_full_name.clone(),
                        complete: true,
                    }),
                ));
            }
        }
        updates
    }

    /// Records stage 3 [`Signature`] for `path_key` and returns the completed
    /// [`ProcessDetails`] (sharing a new `Arc<FileInfo>`) for every alive process
    /// running that image.
    pub(crate) fn finish_stage3(
        &mut self,
        path_key: &Arc<str>,
        signature: Signature,
    ) -> Vec<(ProcessKey, Arc<ProcessDetails>)> {
        let Some(rec) = self.paths.get_mut(path_key) else {
            return Vec::new();
        };
        if rec.users.is_empty() {
            self.paths.remove(path_key);
            return Vec::new();
        }

        let prev = match &rec.stage {
            PathStage::InFlightStage3(info)
            | PathStage::QueuedStage3(info)
            | PathStage::Done(info) => Some(info),
            PathStage::QueuedStage2 | PathStage::InFlightStage2 => None,
        };

        let updated_info = Arc::new(match prev {
            Some(existing) => FileInfo {
                description: existing.description.clone(),
                company: existing.company.clone(),
                version: existing.version.clone(),
                icon: existing.icon.clone(),
                signature,
            },
            None => FileInfo {
                description: None,
                company: None,
                version: None,
                icon: None,
                signature,
            },
        });

        rec.stage = PathStage::Done(Arc::clone(&updated_info));

        let mut updates = Vec::with_capacity(rec.users.len());
        for &key in &rec.users {
            if let Some(proc_rec) = self.processes.get(&key) {
                updates.push((
                    key,
                    Arc::new(ProcessDetails {
                        image_path: proc_rec.image_path.clone(),
                        command_line: proc_rec.command_line.clone(),
                        file_info: Some(Arc::clone(&updated_info)),
                        package_full_name: proc_rec.package_full_name.clone(),
                        complete: true,
                    }),
                ));
            }
        }
        updates
    }

    fn pop_stage1(&mut self) -> Option<ProcessKey> {
        if self.stage1.is_empty() {
            return None;
        }
        if !self.priority_rank.is_empty() {
            let mut best: Option<(usize, usize)> = None; // (queue_index, rank)
            for (i, key) in self.stage1.iter().enumerate() {
                if let Some(&rank) = self.priority_rank.get(key)
                    && best.is_none_or(|(_, best_rank)| rank < best_rank)
                {
                    best = Some((i, rank));
                    if rank == 0 {
                        break;
                    }
                }
            }
            if let Some((idx, _)) = best {
                return self.stage1.remove(idx);
            }
        }
        self.stage1.pop_front()
    }

    fn pop_path_queue(&mut self, is_stage2: bool) -> Option<Arc<str>> {
        let queue = if is_stage2 {
            &mut self.stage2
        } else {
            &mut self.stage3
        };
        if queue.is_empty() {
            return None;
        }
        if !self.priority_rank.is_empty() {
            let mut best: Option<(usize, usize)> = None;
            for (i, path_key) in queue.iter().enumerate() {
                let rank = self.paths.get(path_key).and_then(|rec| {
                    rec.users
                        .iter()
                        .filter_map(|k| self.priority_rank.get(k).copied())
                        .min()
                });
                if let Some(rank) = rank
                    && best.is_none_or(|(_, best_rank)| rank < best_rank)
                {
                    best = Some((i, rank));
                    if rank == 0 {
                        break;
                    }
                }
            }
            if let Some((idx, _)) = best {
                return queue.remove(idx);
            }
        }
        queue.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(pid: u32) -> ProcessKey {
        ProcessKey {
            pid,
            create_time: u64::from(pid) * 100,
        }
    }

    fn facts(path: Option<&str>) -> CheapFacts {
        CheapFacts {
            image_path: path.map(Arc::from),
            command_line: Some(Arc::from("cmd")),
            package_full_name: None,
        }
    }

    fn pending_file_info(desc: &str) -> Arc<FileInfo> {
        Arc::new(FileInfo {
            description: Some(Arc::from(desc)),
            company: None,
            version: None,
            icon: None,
            signature: Signature::Pending,
        })
    }

    #[test]
    fn stages_run_in_strict_order_and_respect_priority() {
        let mut sched = WorkScheduler::new();
        sched.set_signatures_enabled(true);
        let (a, b, c) = (key(1), key(2), key(3));
        sched.sync(&[a, b, c]);
        sched.prioritize(&[c, a]);

        // Stage 1 runs prioritized keys first (c, a), then remaining (b).
        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(c)));
        sched.finish_stage1(c, facts(Some(r"C:\Apps\C.exe")));

        // Even though stage 2 now has work for C, stage 1 MUST still run first!
        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(a)));
        sched.finish_stage1(a, facts(Some(r"C:\Apps\A.exe")));

        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(b)));
        sched.finish_stage1(b, facts(Some(r"C:\Apps\B.exe")));

        // Now change priority to [b, a] before stage 2 runs.
        sched.prioritize(&[b, a]);

        assert_eq!(
            sched.pop_next(),
            Some(WorkItem::Stage2 {
                path_key: Arc::from(r"c:\apps\b.exe"),
                image_path: Arc::from(r"C:\Apps\B.exe"),
            })
        );
        sched.finish_stage2(&Arc::from(r"c:\apps\b.exe"), pending_file_info("B"));

        // Stage 2 for A and C must still run before stage 3 for B!
        assert_eq!(
            sched.pop_next(),
            Some(WorkItem::Stage2 {
                path_key: Arc::from(r"c:\apps\a.exe"),
                image_path: Arc::from(r"C:\Apps\A.exe"),
            })
        );
        sched.finish_stage2(&Arc::from(r"c:\apps\a.exe"), pending_file_info("A"));

        assert_eq!(
            sched.pop_next(),
            Some(WorkItem::Stage2 {
                path_key: Arc::from(r"c:\apps\c.exe"),
                image_path: Arc::from(r"C:\Apps\C.exe"),
            })
        );
        sched.finish_stage2(&Arc::from(r"c:\apps\c.exe"), pending_file_info("C"));

        // Stage 3 respects priority [b, a], then c.
        assert_eq!(
            sched.pop_next(),
            Some(WorkItem::Stage3 {
                path_key: Arc::from(r"c:\apps\b.exe"),
                image_path: Arc::from(r"C:\Apps\B.exe"),
            })
        );
        assert_eq!(
            sched.pop_next(),
            Some(WorkItem::Stage3 {
                path_key: Arc::from(r"c:\apps\a.exe"),
                image_path: Arc::from(r"C:\Apps\A.exe"),
            })
        );
        assert_eq!(
            sched.pop_next(),
            Some(WorkItem::Stage3 {
                path_key: Arc::from(r"c:\apps\c.exe"),
                image_path: Arc::from(r"C:\Apps\C.exe"),
            })
        );
        assert_eq!(sched.pop_next(), None);
    }

    #[test]
    fn shared_file_info_is_computed_once_for_case_insensitive_paths() {
        let mut sched = WorkScheduler::new();
        sched.set_signatures_enabled(true);
        let (p1, p2, p3) = (key(10), key(11), key(12));
        sched.sync(&[p1, p2]);

        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(p1)));
        let (_, d1) = sched
            .finish_stage1(p1, facts(Some(r"C:\Program Files\App\App.exe")))
            .unwrap();
        assert!(!d1.complete);

        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(p2)));
        let (_, d2) = sched
            .finish_stage1(p2, facts(Some(r"c:\program files\app\app.EXE")))
            .unwrap();
        assert!(!d2.complete);

        // Only ONE stage-2 item for both processes.
        let WorkItem::Stage2 { path_key, .. } = sched.pop_next().unwrap() else {
            panic!("expected stage 2");
        };
        let s2_updates = sched.finish_stage2(&path_key, pending_file_info("App"));
        assert_eq!(s2_updates.len(), 2);
        assert!(Arc::ptr_eq(
            s2_updates[0].1.file_info.as_ref().unwrap(),
            s2_updates[1].1.file_info.as_ref().unwrap()
        ));
        assert!(!s2_updates[0].1.complete);

        // Only ONE stage-3 item.
        let WorkItem::Stage3 { path_key, .. } = sched.pop_next().unwrap() else {
            panic!("expected stage 3");
        };
        let s3_updates = sched.finish_stage3(
            &path_key,
            Signature::Signed {
                signer: Arc::from("Acme"),
            },
        );
        assert_eq!(s3_updates.len(), 2);
        assert!(s3_updates.iter().all(|(_, d)| d.complete));
        assert!(Arc::ptr_eq(
            s3_updates[0].1.file_info.as_ref().unwrap(),
            s3_updates[1].1.file_info.as_ref().unwrap()
        ));

        // A third process running the same binary immediately gets complete cached FileInfo.
        sched.sync(&[p1, p2, p3]);
        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(p3)));
        let (_, d3) = sched
            .finish_stage1(p3, facts(Some(r"C:\PROGRAM FILES\APP\app.exe")))
            .unwrap();
        assert!(d3.complete);
        assert!(Arc::ptr_eq(
            d3.file_info.as_ref().unwrap(),
            s3_updates[0].1.file_info.as_ref().unwrap()
        ));
        assert_eq!(sched.pop_next(), None);
    }

    #[test]
    fn eviction_drops_queued_work_and_unreferenced_paths() {
        let mut sched = WorkScheduler::new();
        let (a, b) = (key(1), key(2));
        sched.sync(&[a, b]);

        // Process A finishes stage 1 and queues stage 2; B is still in stage 1.
        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(a)));
        sched.finish_stage1(a, facts(Some(r"C:\OnlyA\a.exe")));

        // Evict both A and B.
        let (evicted, added) = sched.sync(&[]);
        assert_eq!(evicted.len(), 2);
        assert!(!added);
        assert!(!sched.has_work());
        assert_eq!(sched.pop_next(), None);
    }

    #[test]
    fn missing_image_path_completes_after_stage1() {
        let mut sched = WorkScheduler::new();
        let protected = key(4);
        sched.sync(&[protected]);
        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(protected)));
        let (_, d) = sched.finish_stage1(protected, facts(None)).unwrap();
        assert!(d.complete);
        assert!(d.file_info.is_none());
        assert_eq!(sched.pop_next(), None);
    }

    #[test]
    fn stage3_is_not_starved_by_a_continuous_stream_of_earlier_work() {
        let mut sched = WorkScheduler::new();
        sched.set_signatures_enabled(true);
        let first = key(1);
        sched.sync(&[first]);
        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(first)));
        sched.finish_stage1(first, facts(Some(r"C:\Appsirst.exe")));
        let WorkItem::Stage2 { path_key, .. } = sched.pop_next().unwrap() else {
            panic!("expected stage 2");
        };
        sched.finish_stage2(&path_key, pending_file_info("first"));

        // Stage 3 is now waiting. Keep feeding new processes so stage 1 never empties.
        let mut alive = vec![first];
        let mut earlier_jobs = 0;
        let mut next_pid = 100;
        loop {
            next_pid += 1;
            alive.push(key(next_pid));
            sched.sync(&alive);
            match sched.pop_next().unwrap() {
                WorkItem::Stage3 { .. } => break,
                WorkItem::Stage1(k) => {
                    earlier_jobs += 1;
                    sched.finish_stage1(k, facts(None));
                }
                WorkItem::Stage2 { .. } => earlier_jobs += 1,
            }
            assert!(earlier_jobs <= 8, "stage 3 starved");
        }
        assert_eq!(earlier_jobs, 8);
    }

    #[test]
    fn stage3_waits_until_signatures_are_enabled() {
        let mut sched = WorkScheduler::new();
        let first = key(1);
        sched.sync(&[first]);
        assert_eq!(sched.pop_next(), Some(WorkItem::Stage1(first)));
        sched.finish_stage1(first, facts(Some(r"C:\a\a.exe")));
        let Some(WorkItem::Stage2 { path_key, .. }) = sched.pop_next() else {
            panic!("expected stage 2");
        };
        sched.finish_stage2(&path_key, pending_file_info("A"));
        assert_eq!(sched.pop_next(), None);
        sched.set_signatures_enabled(true);
        assert!(matches!(sched.pop_next(), Some(WorkItem::Stage3 { .. })));
    }
}
