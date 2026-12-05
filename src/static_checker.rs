use querying::{
    Check, Checker,
    cache::DatabaseCache,
    geoip::GeoIp,
    lists::{CdnList, RuBlacklist},
    target::Target,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::RwLock, task::JoinSet, time::MissedTickBehavior};

use crate::config::TargetConfig;

#[derive(Clone)]
pub struct StaticSnapshot {
    pub check: Option<Arc<Check>>,
    pub success: bool,
    pub last_check: f64,
    pub last_success: Option<f64>,
    pub duration: f64,
}

impl Default for StaticSnapshot {
    fn default() -> Self {
        Self {
            check: None,
            success: false,
            last_check: 0.0,
            last_success: None,
            duration: 0.0,
        }
    }
}

#[derive(Clone, Default)]
pub struct DatabaseSnapshot {
    pub update_success: bool,
    pub last_update: Option<f64>,
    pub domains: usize,
    pub ipv4_addresses: usize,
}

pub fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub async fn run_database_loop(checker: Arc<Checker>, state: Arc<RwLock<DatabaseSnapshot>>) {
    let cache = DatabaseCache::from_env();
    if let Err(error) = recover_cache(&cache) {
        tracing::error!(%error, "database cache recovery failed");
    }
    let mut cache_loaded = false;
    match cache.load() {
        Ok(bases) => {
            if validate_bases(&bases).is_ok() {
                checker.update_all(bases).await;
                cache_loaded = true;
                let domains = checker.total_domains().await;
                let ipv4_addresses = checker.total_v4s().await;
                let mut db = state.write().await;
                db.update_success = true;
                db.last_update = cache.updated_at().ok().map(|time| time.timestamp() as f64);
                db.domains = domains;
                db.ipv4_addresses = ipv4_addresses;
                tracing::info!(path = %cache.path().display(), "loaded database cache");
            } else {
                tracing::warn!("cached databases are invalid");
            }
        }
        Err(error) => tracing::warn!(%error, "database cache unavailable"),
    }

    let interval = Duration::from_secs(6 * 60 * 60);
    let retry = Duration::from_secs(5 * 60);
    let mut delay = if cache_loaded {
        cache.refresh_delay(interval).unwrap_or(Duration::ZERO)
    } else {
        Duration::ZERO
    };
    loop {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        tracing::info!("refreshing local databases");
        let result =
            match tokio::time::timeout(Duration::from_secs(10 * 60), Checker::download_all()).await
            {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(_) => Err("database download timed out after 10m".to_owned()),
            };
        delay = match result {
            Ok(bases) => match validate_bases(&bases) {
                Ok(()) => {
                    // Install only a complete validated download. The prior in-memory tables
                    // remain active if any source fails or has invalid content.
                    if let Err(error) = store_cache_transactionally(&cache, &bases) {
                        tracing::error!(%error, "failed to persist database cache; retaining last snapshot");
                        state.write().await.update_success = false;
                        delay = retry;
                        continue;
                    }
                    checker.update_all(bases).await;
                    let domains = checker.total_domains().await;
                    let ipv4_addresses = checker.total_v4s().await;
                    let mut db = state.write().await;
                    db.update_success = true;
                    db.last_update = Some(now_seconds());
                    db.domains = domains;
                    db.ipv4_addresses = ipv4_addresses;
                    tracing::info!("local databases updated");
                    interval
                }
                Err(error) => {
                    tracing::error!(%error, "downloaded databases invalid; retaining last snapshot");
                    state.write().await.update_success = false;
                    retry
                }
            },
            Err(error) => {
                tracing::error!(%error, "database download failed; retaining last snapshot");
                state.write().await.update_success = false;
                retry
            }
        };
    }
}

fn validate_bases(bases: &querying::Bases) -> Result<(), String> {
    if bases.1.0.is_empty() || bases.1.1.is_empty() || bases.2.is_empty() {
        return Err("one or more RKN/CDN sources are empty".into());
    }
    GeoIp::load(bases.0.0.clone(), bases.0.1.clone(), bases.0.2.clone())
        .map_err(|e| e.to_string())?;
    let rkn = RuBlacklist::load(bases.1.0.clone(), bases.1.1.clone(), bases.1.2.clone())
        .map_err(|e| e.to_string())?;
    let cdn = CdnList::load(bases.2.clone()).map_err(|e| e.to_string())?;
    if rkn.domain_count == 0 || rkn.v4_count() == 0 || cdn.v4_count() == 0 {
        return Err("RKN/CDN sources have no usable entries".into());
    }
    Ok(())
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".previous");
    path.with_file_name(name)
}

fn recover_cache(cache: &DatabaseCache) -> Result<(), String> {
    let backup = backup_path(cache.path());
    if !backup.exists() {
        return Ok(());
    }
    let current_valid = cache
        .load()
        .is_ok_and(|bases| validate_bases(&bases).is_ok());
    if current_valid {
        fs::remove_dir_all(backup).map_err(|e| e.to_string())?;
    } else {
        if cache.path().exists() {
            fs::remove_dir_all(cache.path()).map_err(|e| e.to_string())?;
        }
        fs::rename(backup, cache.path()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn store_cache_transactionally(
    cache: &DatabaseCache,
    bases: &querying::Bases,
) -> Result<(), String> {
    let backup = backup_path(cache.path());
    if backup.exists() {
        return Err("previous cache backup still exists".into());
    }
    let had_old = cache.path().exists();
    if had_old {
        fs::rename(cache.path(), &backup).map_err(|e| e.to_string())?;
    }
    let result = cache
        .store(bases)
        .map_err(|e| e.to_string())
        .and_then(|()| {
            let written = cache.load().map_err(|e| e.to_string())?;
            validate_bases(&written)
        });
    if let Err(error) = result {
        if cache.path().exists() {
            fs::remove_dir_all(cache.path())
                .map_err(|e| format!("{error}; could not remove partial cache: {e}"))?;
        }
        if had_old {
            fs::rename(&backup, cache.path())
                .map_err(|e| format!("{error}; could not restore cache: {e}"))?;
        }
        return Err(error);
    }
    if had_old && let Err(error) = fs::remove_dir_all(backup) {
        tracing::warn!(%error, "old cache backup cleanup deferred to next startup");
    }
    Ok(())
}

pub async fn run_static_loop(
    checker: Arc<Checker>,
    targets: Vec<TargetConfig>,
    interval: Duration,
    snapshots: Arc<RwLock<Vec<StaticSnapshot>>>,
) {
    let mut tasks = JoinSet::new();
    for (index, target) in targets.into_iter().enumerate() {
        let checker = checker.clone();
        let snapshots = snapshots.clone();
        tasks.spawn(async move {
            // An empty Checker would report false Clear verdicts before its first DB load.
            while checker.last_update().is_none() {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let started = std::time::Instant::now();
                let result = tokio::time::timeout(
                    Duration::from_secs(90),
                    checker.check(Target::from(target.target.as_str())),
                )
                .await;
                let timestamp = now_seconds();
                let mut state = snapshots.write().await;
                let entry = &mut state[index];
                entry.last_check = timestamp;
                entry.duration = started.elapsed().as_secs_f64();
                match result {
                    Ok(Ok(check)) => {
                        entry.check = Some(Arc::new(check));
                        entry.success = true;
                        entry.last_success = Some(timestamp);
                        tracing::debug!(target = %target.name, "static check completed");
                    }
                    Ok(Err(error)) => {
                        entry.success = false;
                        tracing::warn!(target = %target.name, %error, "static check failed");
                    }
                    Err(_) => {
                        entry.success = false;
                        tracing::warn!(target = %target.name, "static check timed out");
                    }
                }
                drop(state);
            }
        });
    }
    while let Some(result) = tasks.join_next().await {
        let Err(error) = result;
        tracing::error!(%error, "static target task exited");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn rejects_empty_download_instead_of_replacing_active_lists() {
        let bases: querying::Bases = (
            (vec![], vec![], vec![]),
            (VecDeque::new(), VecDeque::new(), VecDeque::new()),
            VecDeque::new(),
        );
        assert!(validate_bases(&bases).is_err());
    }
}
