use rayon::prelude::*;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum StageOrder {
    #[default]
    Input,
    ByFolder,
    RoundRobin,
}

fn folder_groups<J>(jobs: &[J], parent: impl Fn(&J) -> &Path) -> Vec<Vec<usize>> {
    let mut folder_indices = HashMap::new();
    let mut groups = Vec::<Vec<usize>>::new();
    for (index, job) in jobs.iter().enumerate() {
        let folder = *folder_indices.entry(parent(job)).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[folder].push(index);
    }
    groups
}

fn interleaved(groups: Vec<Vec<usize>>, len: usize) -> Vec<usize> {
    let mut folders: VecDeque<_> = groups.into_iter().map(Vec::into_iter).collect();
    let mut indices = Vec::with_capacity(len);
    while let Some(mut folder) = folders.pop_front() {
        indices.push(folder.next().unwrap());
        if folder.len() > 0 {
            folders.push_back(folder);
        }
    }
    indices
}

fn round_robin_indices<J>(jobs: &[J], parent: impl Fn(&J) -> &Path) -> Option<Vec<usize>> {
    let groups = folder_groups(jobs, parent);
    (groups.len() > 1 && groups.len() < jobs.len()).then(|| interleaved(groups, jobs.len()))
}

pub(super) fn interleave_jobs<J>(jobs: Vec<J>, parent: impl Fn(&J) -> &Path) -> Vec<J> {
    let Some(indices) = round_robin_indices(&jobs, parent) else {
        return jobs;
    };
    let mut jobs: Vec<_> = jobs.into_iter().map(Some).collect();
    indices
        .into_iter()
        .map(|index| jobs[index].take().unwrap())
        .collect()
}

pub(crate) fn stage_jobs<J: Sync, T: Send>(
    jobs: &[J],
    workers: usize,
    order: StageOrder,
    parent: impl Fn(&J) -> &Path,
    stage: impl Fn(&J) -> Result<T, String> + Sync,
) -> Result<Vec<T>, String> {
    let workers = workers.min(jobs.len());
    if workers <= 1 {
        return jobs.iter().map(stage).collect();
    }
    let groups = (order == StageOrder::ByFolder).then(|| folder_groups(jobs, &parent));
    let indices = if order == StageOrder::RoundRobin {
        round_robin_indices(jobs, parent)
    } else {
        None
    };
    let work_count = groups.as_ref().map_or(jobs.len(), Vec::len);
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let results = (0..workers.min(work_count))
        .into_par_iter()
        .map(|_| {
            let mut staged = Vec::new();
            while !failed.load(Relaxed) {
                let work = next.fetch_add(1, Relaxed);
                if work >= work_count {
                    break;
                }
                let job_indices = match (&groups, &indices) {
                    (Some(groups), _) => groups[work].as_slice(),
                    (_, Some(indices)) => std::slice::from_ref(&indices[work]),
                    _ => std::slice::from_ref(&work),
                };
                for &index in job_indices {
                    if failed.load(Relaxed) {
                        break;
                    }
                    match stage(&jobs[index]) {
                        Ok(result) => staged.push((index, result)),
                        Err(error) => {
                            failed.store(true, Relaxed);
                            return Err(error);
                        }
                    }
                }
            }
            Ok(staged)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut ordered: Vec<_> = std::iter::repeat_with(|| None).take(jobs.len()).collect();
    for (index, result) in results.into_iter().flatten() {
        ordered[index] = Some(result);
    }
    Ok(ordered.into_iter().map(Option::unwrap).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_orders_keep_relative_order_and_return_the_original_result_order() {
        fn parent<'a>(file: &'a &str) -> &'a Path {
            Path::new(file).parent().unwrap()
        }
        let files = ["a/1", "a/2", "b/1", "c/1", "b/2", "a/3"];
        let groups = folder_groups(&files, parent);
        assert_eq!(groups, [vec![0, 1, 5], vec![2, 4], vec![3]]);
        assert_eq!(
            interleave_jobs(files.to_vec(), parent),
            ["a/1", "b/1", "c/1", "a/2", "b/2", "a/3"]
        );
        assert!(round_robin_indices(&["a/1", "a/2"], parent).is_none());
        assert!(round_robin_indices(&["a/1", "b/1"], parent).is_none());
        for order in [
            StageOrder::Input,
            StageOrder::ByFolder,
            StageOrder::RoundRobin,
        ] {
            assert_eq!(
                stage_jobs(&files, 3, order, parent, |file| Ok(*file)).unwrap(),
                files
            );
        }
    }
}
