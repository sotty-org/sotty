// Vendored from alacritty_terminal 0.26.0 (src/sync.rs).
// Copyright Alacritty contributors. Licensed under the Apache License, Version 2.0;
// see pty/LICENSE-APACHE. Modified for Sotty; changes are marked "Sotty:".

// Sotty: 模块文档换成了中文。上游是 "Synchronization types. Most importantly, a fair mutex is
// included."
//! 公平锁：PTY 线程和主线程共享内核时用（设计草案 §1.2）。

// Sotty: 下面三个给计数的 Guard 用。
use std::cell::Cell;
use std::ops::{Deref, DerefMut};

use parking_lot::{Mutex, MutexGuard};

// Sotty: debug 构建里数这个线程拿着几把内核锁（[`held_here`]）。
thread_local! {
    static HELD: Cell<usize> = const { Cell::new(0) };
}

/// Sotty: 这个线程现在拿着几把 [`FairMutex`] 的数据锁（不算 lease）。只在 debug 构建里数，
/// release 构建总是 0。主线程调宿主（Swift 外壳）之前断言为 0：宿主在回调里可能转 run loop
/// 或者调回来，拿着锁会卡住 PTY 线程，或者在同一把锁上自己等自己。
pub fn held_here() -> usize {
    if cfg!(debug_assertions) {
        HELD.get()
    } else {
        0
    }
}

/// Sotty: [`FairMutex`] 的数据锁的守卫，debug 构建里顺带计数（[`held_here`]）。
pub struct Guard<'a, T> {
    inner: MutexGuard<'a, T>,
}

// Sotty: Guard 的一部分。
impl<'a, T> Guard<'a, T> {
    fn new(inner: MutexGuard<'a, T>) -> Self {
        if cfg!(debug_assertions) {
            HELD.set(HELD.get() + 1);
        }
        Guard { inner }
    }
}

// Sotty: Guard 的一部分。
impl<T> Drop for Guard<'_, T> {
    fn drop(&mut self) {
        if cfg!(debug_assertions) {
            HELD.set(HELD.get() - 1);
        }
    }
}

// Sotty: Guard 的一部分。
impl<T> Deref for Guard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.inner
    }
}

// Sotty: Guard 的一部分。
impl<T> DerefMut for Guard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

/// A fair mutex.
///
/// Uses an extra lock to ensure that if one thread is waiting that it will get
/// the lock before a single thread can re-lock it.
pub struct FairMutex<T> {
    /// Data.
    data: Mutex<T>,
    /// Next-to-access.
    next: Mutex<()>,
}

impl<T> FairMutex<T> {
    /// Create a new fair mutex.
    pub fn new(data: T) -> FairMutex<T> {
        FairMutex { data: Mutex::new(data), next: Mutex::new(()) }
    }

    /// Acquire a lease to reserve the mutex lock.
    ///
    /// This will prevent others from acquiring a terminal lock, but block if anyone else is
    /// already holding a lease.
    pub fn lease(&self) -> MutexGuard<'_, ()> {
        self.next.lock()
    }

    /// Lock the mutex.
    // Sotty: the locking methods return a counting Guard.
    pub fn lock(&self) -> Guard<'_, T> {
        // Must bind to a temporary or the lock will be freed before going
        // into data.lock().
        let _next = self.next.lock();
        Guard::new(self.data.lock())
    }

    /// Unfairly lock the mutex.
    pub fn lock_unfair(&self) -> Guard<'_, T> {
        Guard::new(self.data.lock())
    }

    /// Unfairly try to lock the mutex.
    pub fn try_lock_unfair(&self) -> Option<Guard<'_, T>> {
        self.data.try_lock().map(Guard::new)
    }

    /// Sotty: 公平地试着加锁：有人占着 lease（正在用或者排着队）就不加，不插到它前面。
    pub fn try_lock(&self) -> Option<Guard<'_, T>> {
        let _next = self.next.try_lock()?;
        self.data.try_lock().map(Guard::new)
    }
}

// Sotty: tests for the counting guard.
// 计数只在 debug 构建里有，release 下整个模块不编译。
#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;

    #[test]
    fn guards_count_while_they_live() {
        let a = FairMutex::new(1);
        let b = FairMutex::new(2);
        assert_eq!(held_here(), 0);
        let ga = a.lock();
        let gb = b.lock_unfair();
        assert_eq!(held_here(), 2);
        drop(ga);
        assert_eq!(held_here(), 1);
        drop(gb);
        let gc = a.try_lock_unfair().unwrap();
        assert_eq!(held_here(), 1);
        // 拿不到时不算。
        assert!(a.try_lock_unfair().is_none());
        assert_eq!(held_here(), 1);
        drop(gc);
        // lease 不是数据锁。
        let _lease = a.lease();
        assert_eq!(held_here(), 0);
    }

    /// Sotty: 有人占着 lease 或者数据锁时 `try_lock` 都拿不到；拿到以后 lease 已经放了，和 `lock`
    /// 一样，别人可以接着排队。
    #[test]
    fn try_lock_yields_to_a_lease() {
        let m = FairMutex::new(());
        let lease = m.lease();
        assert!(m.try_lock().is_none());
        assert_eq!(held_here(), 0);
        drop(lease);
        let g = m.lock_unfair();
        assert!(m.try_lock().is_none());
        drop(g);
        let g = m.try_lock().unwrap();
        assert_eq!(held_here(), 1);
        assert!(m.next.try_lock().is_some());
        drop(g);
    }

    /// 别的线程拿着锁不算在这个线程上。
    #[test]
    fn the_count_is_per_thread() {
        let m = std::sync::Arc::new(FairMutex::new(()));
        let g = m.lock();
        let other = std::thread::spawn(held_here).join().unwrap();
        assert_eq!(other, 0);
        assert_eq!(held_here(), 1);
        drop(g);
    }
}
