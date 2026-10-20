//! 异步光栅化线程池。只做 CPU 光栅化，结果送回渲染线程，由渲染线程分配图集、上传。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::GlyphKey;
use crate::font::{FontBackend, RasterOutput, Resolved};

/// worker 有结果时调用，由 app 提供（通常是给事件循环 post 一个用户事件）
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub(super) struct Job<F> {
    pub key: GlyphKey,
    pub text: Box<str>,
    pub resolved: Resolved<F>,
    pub span: u8,
}

pub(super) struct Done {
    pub key: GlyphKey,
    pub out: RasterOutput,
}

pub(super) struct Workers<B: FontBackend> {
    jobs: Option<Sender<Job<B::Face>>>,
    done: Receiver<Done>,
    /// 渲染线程排空结果之前只唤醒一次，避免一屏冷字形发几千次唤醒
    notified: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl<B: FontBackend> Workers<B> {
    pub fn new(fonts: Arc<B>, count: usize, waker: Waker) -> Self {
        let (jobs, job_rx) = mpsc::channel::<Job<B::Face>>();
        let (done_tx, done) = mpsc::channel();
        let job_rx = Arc::new(Mutex::new(job_rx));
        let notified = Arc::new(AtomicBool::new(false));
        let threads = (0..count.max(1))
            .map(|i| {
                let (fonts, job_rx, done_tx, notified, waker) = (
                    fonts.clone(),
                    job_rx.clone(),
                    done_tx.clone(),
                    notified.clone(),
                    waker.clone(),
                );
                std::thread::Builder::new()
                    .name(format!("kelp-raster-{i}"))
                    .spawn(move || {
                        loop {
                            // 只在取任务时持锁，光栅化时放开
                            let Ok(job) = job_rx.lock().unwrap().recv() else {
                                break;
                            };
                            let out = fonts.rasterize(&job.text, &job.resolved, job.span);
                            if done_tx.send(Done { key: job.key, out }).is_err() {
                                break;
                            }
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
            notified,
            threads,
        }
    }

    pub fn submit(&self, job: Job<B::Face>) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }

    pub fn try_recv(&self) -> Option<Done> {
        self.done.try_recv().ok()
    }

    /// 渲染线程开始排空结果时调用；之后新完成的结果会再唤醒一次
    pub fn rearm(&self) {
        self.notified.store(false, Ordering::Release);
    }
}

impl<B: FontBackend> Drop for Workers<B> {
    fn drop(&mut self) {
        self.jobs = None;
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
