//! 异步光栅化线程池。选字（resolve）和光栅化都在这里做，结果送回渲染线程，由渲染线程分配图集、上传。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::GlyphKey;
use crate::font::{FontBackend, RasterOutput, Style};

/// worker 有结果时调用，由 app 提供（通常是给事件循环 post 一个用户事件）
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub(super) struct Job {
    pub key: GlyphKey,
    pub text: Box<str>,
    pub style: Style,
    pub span: u8,
}

pub(super) struct Done {
    pub key: GlyphKey,
    pub out: RasterOutput,
}

pub(super) struct Workers<B: FontBackend> {
    jobs: Option<Sender<Job>>,
    done: Receiver<Done>,
    /// 置位后 worker 跳过队列里剩下的任务。换字号、换 scale 时旧的 Glyphs 被 drop，
    /// 不必等几千个冷字形画完（审查实测 4000 个汉字时阻塞 178 ms）
    cancelled: Arc<AtomicBool>,
    _fonts: std::marker::PhantomData<B>,
    /// 渲染线程排空结果之前只唤醒一次，避免一屏冷字形发几千次唤醒
    notified: Arc<AtomicBool>,
    /// 交给 worker 的任务数，和 worker 处理完的（画完送出，或者取消后跳过）。两者相等时 worker
    /// 手上没有活了，结果可能还在通道里没被取走
    submitted: AtomicUsize,
    finished: Arc<AtomicUsize>,
    threads: Vec<JoinHandle<()>>,
}

impl<B: FontBackend> Workers<B> {
    pub fn new(fonts: Arc<B>, count: usize, waker: Waker) -> Self {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (done_tx, done) = mpsc::channel();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let notified = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicUsize::new(0));
        let threads = (0..count.max(1))
            .map(|i| {
                let (fonts, job_rx, done_tx, notified, waker, cancelled, finished) = (
                    fonts.clone(),
                    job_rx.clone(),
                    done_tx.clone(),
                    notified.clone(),
                    waker.clone(),
                    cancelled.clone(),
                    finished.clone(),
                );
                std::thread::Builder::new()
                    .name(format!("sotty-raster-{i}"))
                    .spawn(move || {
                        loop {
                            // 只在取任务时持锁，光栅化时放开
                            let Ok(job) = job_rx.lock().unwrap().recv() else {
                                break;
                            };
                            if cancelled.load(Ordering::Acquire) {
                                finished.fetch_add(1, Ordering::Release);
                                continue;
                            }
                            let resolved = fonts.resolve(&job.text, job.style);
                            let out = fonts.rasterize(&job.text, &resolved, job.span);
                            if done_tx.send(Done { key: job.key, out }).is_err() {
                                break;
                            }
                            finished.fetch_add(1, Ordering::Release);
                            if !notified.swap(true, Ordering::AcqRel) {
                                waker();
                            }
                        }
                    })
                    .expect("启动光栅化线程")
            })
            .collect();
        Workers {
            jobs: Some(jobs),
            done,
            cancelled,
            _fonts: std::marker::PhantomData,
            notified,
            submitted: AtomicUsize::new(0),
            finished,
            threads,
        }
    }

    pub fn submit(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            self.submitted.fetch_add(1, Ordering::Relaxed);
            let _ = jobs.send(job);
        }
    }

    /// 交出去的任务 worker 都处理完了（测试用来代替固定的 sleep）
    pub fn idle(&self) -> bool {
        self.finished.load(Ordering::Acquire) == self.submitted.load(Ordering::Relaxed)
    }

    pub fn try_recv(&self) -> Option<Done> {
        self.done.try_recv().ok()
    }

    /// 取消标志：Drop 时置上，worker 不再接新任务（测试用来确认 Drop 只等正在画的那几个）
    #[cfg(test)]
    pub fn cancelled(&self) -> Arc<AtomicBool> {
        self.cancelled.clone()
    }

    /// 渲染线程开始排空结果时调用；之后新完成的结果会再唤醒一次
    pub fn rearm(&self) {
        self.notified.store(false, Ordering::Release);
    }
}

impl<B: FontBackend> Drop for Workers<B> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.jobs = None;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
