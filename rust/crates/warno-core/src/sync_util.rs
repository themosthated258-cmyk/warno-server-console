//! 生产级不崩溃取锁辅助工具。
//!
//! 当某线程持锁期间异常退出导致锁被标记为 poisoned 时，统一通过
//! `into_inner()` 恢复内部守卫，避免其余工作线程因 `.lock().expect(...)`
//! 产生雪崩式连环崩溃。

use regex::{Captures, Match, Regex, Replacer};
use std::borrow::Cow;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;
use tokio::sync::Semaphore;

/// 默认全局阻塞磁盘 I/O 并发上限（适配 1C1G，防止慢盘雪崩耗尽线程池）。
pub const DEFAULT_BLOCKING_IO_CONCURRENCY: usize = 8;
/// 默认阻塞任务排队等待超时（超过即快速失败返回中文错误，绝不无界积压）。
pub const DEFAULT_BLOCKING_QUEUE_TIMEOUT: Duration = Duration::from_secs(3);
/// 常规阻塞磁盘操作超时。
pub const DEFAULT_BLOCKING_EXEC_TIMEOUT: Duration = Duration::from_secs(10);
/// 重型数据热更/批量校验阻塞操作超时。
pub const HEAVY_BLOCKING_EXEC_TIMEOUT: Duration = Duration::from_secs(60);

/// 受并发上限、排队超时和执行超时保护的阻塞任务执行器。
#[derive(Clone, Debug)]
pub struct BoundedBlockingPool {
    sem: Arc<Semaphore>,
    queue_timeout: Duration,
}

impl BoundedBlockingPool {
    pub fn new(max_concurrency: usize, queue_timeout: Duration) -> Self {
        Self {
            sem: Arc::new(Semaphore::new(max_concurrency.max(1))),
            queue_timeout,
        }
    }

    /// 在受限阻塞池中执行同步磁盘/重任务，带排队上限、执行超时与取消，失败统一返回中文错误。
    pub async fn run<T, F>(
        &self,
        label: &'static str,
        exec_timeout: Duration,
        f: F,
    ) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let permit =
            match tokio::time::timeout(self.queue_timeout, Arc::clone(&self.sem).acquire_owned())
                .await
            {
                Ok(Ok(p)) => p,
                Ok(Err(_)) => return Err(format!("磁盘任务队列已关闭（{label}）")),
                Err(_) => return Err(format!("磁盘操作队列繁忙，请稍后重试（{label}）")),
            };

        let mut handle = tokio::task::spawn_blocking(move || {
            let _guard = permit;
            f()
        });

        match tokio::time::timeout(exec_timeout, &mut handle).await {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(e)) => Err(format!("后台磁盘任务异常中断（{label}）：{e}")),
            Err(_) => {
                handle.abort();
                Err(format!(
                    "磁盘操作超时（超过 {} 秒）：{label}",
                    exec_timeout.as_secs().max(1)
                ))
            }
        }
    }
}

static GLOBAL_BLOCKING_IO_POOL: LazyLock<BoundedBlockingPool> = LazyLock::new(|| {
    BoundedBlockingPool::new(
        DEFAULT_BLOCKING_IO_CONCURRENCY,
        DEFAULT_BLOCKING_QUEUE_TIMEOUT,
    )
});

/// 使用全局受限阻塞池执行磁盘/重任务（并发上限 8、排队上限 3 秒、可配执行超时与中文错误）。
pub async fn run_blocking_bounded<T, F>(
    label: &'static str,
    exec_timeout: Duration,
    f: F,
) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    GLOBAL_BLOCKING_IO_POOL.run(label, exec_timeout, f).await
}

/// 无 panic/expect 的静态正则封装。
///
/// 生产路径绝不调用 `.unwrap()`/`.expect()`；所有内置正则由单元测试统一断言 `is_valid()`。
#[derive(Debug)]
pub struct StaticRegex(Option<Regex>);

impl StaticRegex {
    /// 编译静态正则表达式；非法正则降级为 `None`（永不 panic）。
    pub fn new(pattern: &str) -> Self {
        Self(Regex::new(pattern).ok())
    }

    /// 供单元测试断言该静态正则已成功编译。
    #[inline]
    pub fn is_valid(&self) -> bool {
        self.0.is_some()
    }

    #[inline]
    pub fn is_match(&self, text: &str) -> bool {
        self.0.as_ref().is_some_and(|r| r.is_match(text))
    }

    #[inline]
    pub fn captures<'h>(&self, text: &'h str) -> Option<Captures<'h>> {
        self.0.as_ref().and_then(|r| r.captures(text))
    }

    #[inline]
    pub fn find<'h>(&self, text: &'h str) -> Option<Match<'h>> {
        self.0.as_ref().and_then(|r| r.find(text))
    }

    pub fn captures_iter<'r, 'h>(
        &'r self,
        text: &'h str,
    ) -> impl Iterator<Item = Captures<'h>> + use<'r, 'h> {
        self.0.iter().flat_map(move |r| r.captures_iter(text))
    }

    #[inline]
    pub fn replace<'h, R: Replacer>(&self, text: &'h str, rep: R) -> Cow<'h, str> {
        match &self.0 {
            Some(r) => r.replace(text, rep),
            None => Cow::Borrowed(text),
        }
    }

    #[inline]
    pub fn replace_all<'h, R: Replacer>(&self, text: &'h str, rep: R) -> Cow<'h, str> {
        match &self.0 {
            Some(r) => r.replace_all(text, rep),
            None => Cow::Borrowed(text),
        }
    }
}

/// 获取 `Mutex` 锁；若锁已被毒化则安全恢复内部守卫而不 panic。
#[inline]
pub fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 获取 `RwLock` 读锁；若锁已被毒化则安全恢复内部守卫而不 panic。
#[inline]
pub fn read_unpoisoned<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|e| e.into_inner())
}

/// 获取 `RwLock` 写锁；若锁已被毒化则安全恢复内部守卫而不 panic。
#[inline]
pub fn write_unpoisoned<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    #[allow(clippy::panic)]
    fn lock_unpoisoned_recovers_after_poison() {
        let m = Arc::new(Mutex::new(41_u32));
        let m2 = Arc::clone(&m);
        let handle = std::thread::spawn(move || {
            let mut g = lock_unpoisoned(&m2);
            *g = 42;
            panic!("故意制造毒化锁以验证恢复能力");
        });
        assert!(handle.join().is_err());

        let mut g = lock_unpoisoned(&m);
        assert_eq!(*g, 42);
        *g = 99;
        drop(g);
        assert_eq!(*lock_unpoisoned(&m), 99);
    }

    #[test]
    #[allow(clippy::panic)]
    fn rwlock_unpoisoned_recovers_after_poison() {
        let rw = Arc::new(RwLock::new(String::from("init")));
        let rw2 = Arc::clone(&rw);
        let handle = std::thread::spawn(move || {
            let mut g = write_unpoisoned(&rw2);
            *g = String::from("dirty");
            panic!("故意制造毒化读写锁以验证恢复能力");
        });
        assert!(handle.join().is_err());

        assert_eq!(*read_unpoisoned(&rw), "dirty");
        *write_unpoisoned(&rw) = String::from("recovered");
        assert_eq!(*read_unpoisoned(&rw), "recovered");
    }

    #[test]
    fn static_regex_handles_valid_and_invalid_patterns_without_panic() {
        let ok = StaticRegex::new(r"^\d{3}$");
        assert!(ok.is_valid());
        assert!(ok.is_match("123"));
        assert!(!ok.is_match("abc"));

        let bad = StaticRegex::new(r"[unclosed");
        assert!(!bad.is_valid());
        assert!(!bad.is_match("anything"));
        assert!(bad.captures("anything").is_none());
        assert_eq!(bad.replace("abc", "x"), "abc");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn bounded_blocking_slow_disk_never_stalls_network_or_sse_heartbeat() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Instant;

        // 单线程 Tokio 运行时模拟 1C1G 最严苛场景：注入 180ms 慢磁盘任务，
        // 同时以 15ms 频率触发模拟 SSE 心跳，验证事件循环与心跳绝不被卡死。
        let pool = BoundedBlockingPool::new(2, Duration::from_millis(200));
        let ticks = Arc::new(AtomicUsize::new(0));
        let max_gap_ms = Arc::new(AtomicUsize::new(0));
        let ticks_c = Arc::clone(&ticks);
        let max_gap_c = Arc::clone(&max_gap_ms);

        let heartbeat = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(15));
            let mut prev = Instant::now();
            for _ in 0..10 {
                interval.tick().await;
                let gap = prev.elapsed().as_millis() as usize;
                prev = Instant::now();
                max_gap_c.fetch_max(gap, Ordering::Relaxed);
                ticks_c.fetch_add(1, Ordering::Relaxed);
            }
        });

        let slow_res = pool
            .run("慢盘注入测试", Duration::from_secs(2), || {
                std::thread::sleep(Duration::from_millis(180));
                42_u32
            })
            .await;

        assert_eq!(slow_res.ok(), Some(42_u32));
        let _ = heartbeat.await;
        assert!(
            ticks.load(Ordering::Relaxed) >= 8,
            "慢盘期间 SSE 心跳次数不足: {}",
            ticks.load(Ordering::Relaxed)
        );
        assert!(
            max_gap_ms.load(Ordering::Relaxed) < 120,
            "慢盘阻塞了事件循环，心跳最大间隔 {}ms",
            max_gap_ms.load(Ordering::Relaxed)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn bounded_blocking_enforces_concurrency_limit_and_exec_timeout() {
        let pool = BoundedBlockingPool::new(1, Duration::from_millis(40));
        let p1 = pool.clone();
        let holder = tokio::spawn(async move {
            p1.run("占满槽位测试", Duration::from_secs(2), || {
                std::thread::sleep(Duration::from_millis(150));
            })
            .await
        });
        tokio::time::sleep(Duration::from_millis(15)).await;

        let busy_err = pool
            .run("排队溢出测试", Duration::from_secs(1), || 1)
            .await
            .unwrap_err();
        assert!(
            busy_err.contains("队列繁忙"),
            "预期中文队列繁忙错误，实际: {busy_err}"
        );
        let _ = holder.await;

        let timeout_err = pool
            .run("执行超时测试", Duration::from_millis(40), || {
                std::thread::sleep(Duration::from_millis(200));
                1
            })
            .await
            .unwrap_err();
        assert!(
            timeout_err.contains("超时"),
            "预期中文超时错误，实际: {timeout_err}"
        );
    }
}
