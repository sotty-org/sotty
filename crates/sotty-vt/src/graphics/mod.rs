//! kitty graphics protocol：图片仓库、摆放和应答（设计见 docs/design/sotty-core.md「内嵌图片」）。
//!
//! 照着 kitty 的协议规范实现（kitty 本身是 GPL，没有参考它的代码）；行为细节和 libghostty
//! 对过，见 sotty-vt-difftest 的 `tests/graphics.rs`。
//!
//! 持锁时不做重活：PNG 只读文件头取宽高，数据原样交给渲染端去解码。

mod command;
mod diacritics;
mod handoff;
mod payload;
pub(crate) mod placeholder;
mod png;
mod store;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sotty_core::{
    ImageData, ImageFormat, ImageId, ImageLayer, ImagePlacement, ImagePolicy, PixelRect,
};

use crate::storage::FxHashMap;
pub(crate) use command::Command;
use payload::Payload;
#[cfg(test)]
pub(crate) use payload::{INFLATE_STEP, OVERSHOOT};
#[cfg(test)]
pub(crate) use store::DENSE_SCANNED;
use store::{Hit, Images, Placements, Stored};

/// 同时进行中的分块传输最多几个，再多就丢掉最老的。
const MAX_PENDING: usize = 4;
/// 图片最多几张、摆放最多几个，超出时淘汰最久没用到的图片、最早的摆放。字节上限之外再限个数：
/// 1×1 的图只有 4 字节，只按字节算可以存上千万张（libghostty 没有这两个上限，见差异清单 image-count-caps）。
const MAX_IMAGES: usize = 4096;
const MAX_PLACEMENTS: usize = 8192;
/// 由终端分配的图片 id 从这里开始往上数（和 libghostty 一致），避开程序常用的小编号。
const FIRST_IMPLICIT_ID: u32 = 2_147_483_647;

fn next_image_id() -> ImageId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    ImageId(NEXT.fetch_add(1, Ordering::Relaxed))
}

/// 一次摆放。位置用行的稳定编号记（和选区一样），所以跟着滚动走；所在的行被修剪掉时一起删。
#[derive(Clone, Debug)]
pub(crate) struct Placement {
    kitty_id: u32,
    placement_id: u32,
    /// 摆在 alt screen 上。
    alt: bool,
    /// 虚拟摆放（U=1）：不直接显示，给 Unicode placeholder 提供图片和格数。
    virtual_placement: bool,
    anchor_row: u64,
    col: u16,
    offset_px: (u16, u16),
    /// 程序要求的 c、r（0 表示没给）。实际尺寸和覆盖的格数按当前的格子像素尺寸现算，
    /// 格子尺寸变了（字号、缩放）就跟着变。
    req: (u32, u32),
    src: PixelRect,
    z: i32,
    /// 插入序号（摆放表分配），同层同 z 时后摆的在上面。
    seq: u64,
}

/// 差分测试用：仓库里的一张图。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KittyImageInfo {
    pub id: u32,
    pub number: u32,
    pub width: u32,
    pub height: u32,
}

/// 差分测试用：一次摆放，字段对应 libghostty 的 placement iterator 和 render info。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KittyPlacementInfo {
    pub image_id: u32,
    pub placement_id: u32,
    pub is_virtual: bool,
    pub offset_px: (u32, u32),
    pub src: (u32, u32, u32, u32),
    pub z: i32,
    /// 非虚拟摆放在视口里的 (列, 行)；虚拟摆放是 None。
    pub viewport: Option<(i32, i32)>,
    pub size_px: (u32, u32),
    pub grid: (u32, u32),
}

/// 摆放的几何：画多大、覆盖几格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Geometry {
    pub(crate) size_px: (u32, u32),
    pub(crate) cols: u16,
    pub(crate) rows: u16,
}

impl Placement {
    pub(crate) fn geometry(&self, cell_px: (u16, u16)) -> Geometry {
        geometry(self.req, self.src, self.offset_px, cell_px)
    }
}

/// X/Y 偏移最多到格子尺寸减 1（kitty 和 libghostty 都这样夹）。
pub(crate) fn clamp_offset(offset: (u16, u16), cell_px: (u16, u16)) -> (u16, u16) {
    (
        offset.0.min(cell_px.0.saturating_sub(1)),
        offset.1.min(cell_px.1.saturating_sub(1)),
    )
}

/// kitty 的规则（和 libghostty 逐项对过）：
/// - 都没给：`src` 的原始尺寸；
/// - 给了 c 和 r：画在 c×r 格里，图从偏移处开始，所以宽高是 c×格宽 − X、r×格高 − Y，覆盖的格数就是 c、r；
/// - 只给一个：这一边同上，另一边按 `src` 的宽高比推出（四舍五入）。
///
/// 后两种以外，覆盖的格数是偏移加尺寸除以格子尺寸、向上取整。
fn geometry(req: (u32, u32), src: PixelRect, offset: (u16, u16), cell_px: (u16, u16)) -> Geometry {
    let (cw, ch) = (cell_px.0.max(1) as u64, cell_px.1.max(1) as u64);
    let (sw, sh) = (src.width as u64, src.height as u64);
    let (ox, oy) = clamp_offset(offset, cell_px);
    let (ox, oy) = (ox as u64, oy as u64);
    let scale = |v: u64, num: u64, den: u64| (v * num + den / 2).checked_div(den).unwrap_or(0);
    let (w, h) = match req {
        (0, 0) => (sw, sh),
        (c, 0) => {
            let w = (c as u64 * cw).saturating_sub(ox);
            (w, scale(w, sh, sw))
        }
        (0, r) => {
            let h = (r as u64 * ch).saturating_sub(oy);
            (scale(h, sw, sh), h)
        }
        (c, r) => (
            (c as u64 * cw).saturating_sub(ox),
            (r as u64 * ch).saturating_sub(oy),
        ),
    };
    let clamp16 = |v: u64| v.min(u16::MAX as u64) as u16;
    let clamp32 = |v: u64| v.min(u32::MAX as u64) as u32;
    let (cols, rows) = match req {
        (c, r) if c > 0 && r > 0 => (c as u64, r as u64),
        _ => ((ox + w).div_ceil(cw), (oy + h).div_ceil(ch)),
    };
    Geometry {
        size_px: (clamp32(w), clamp32(h)),
        cols: clamp16(cols),
        rows: clamp16(rows),
    }
}

pub(crate) struct Pending {
    cmd: Command,
    /// 已经收到的数据，每块到了就解码（解压）。
    payload: Payload,
}

/// 一条很长的 APC 收到一半、控制数据已经收全时，后面的 payload 交给谁（`Graphics::stream_begin`）。
/// 边收边解，不用把整条 APC 攒起来，最后一次解。
pub(crate) enum Stream {
    /// 控制数据不对，或者图片功能关着：整条丢掉，和攒起来再处理的结果一样。
    Discard,
    /// 不是传输（摆放、删除……），payload 用不上：丢掉 payload，结束时照常执行。
    Other(Command),
    /// 一次新传输（`a=t/T/q`）。
    New(Box<Pending>),
    /// 分块传输的后续块。`over`：收到这里已经超过进行中传输的总上限。
    Continue { chunk: Command, over: bool },
}

/// 执行命令时需要的终端状态。
pub(crate) struct Ctx {
    pub(crate) alt: bool,
    /// 光标所在行的稳定编号、列。
    pub(crate) cursor: (u64, u16),
    /// 活动区第 0 行的稳定编号。
    pub(crate) active_top: u64,
    pub(crate) cols: u16,
    pub(crate) cell_px: (u16, u16),
}

/// 执行结果：要写回 PTY 的应答，以及光标要怎么动（下移的行数、新的列）。
#[derive(Default)]
pub(crate) struct Outcome {
    pub(crate) reply: Option<Vec<u8>>,
    pub(crate) cursor_down: usize,
    pub(crate) cursor_col: Option<u16>,
}

type Error = &'static str;

pub(crate) struct Graphics {
    policy: ImagePolicy,
    images: Images,
    placements: Placements,
    pending: Vec<Pending>,
    next_implicit_id: u32,
    clock: u64,
    /// 没有任何摆放的图片。ED 2 和 `d=A`、`d=R` 只删这些，不用逐张查（M2 复查）。
    unplaced: BTreeSet<u32>,
    /// 图片或摆放变了就加一，快照据此判断要不要重写 `images`。
    pub(crate) generation: u64,
}

impl Default for Graphics {
    fn default() -> Self {
        Graphics {
            policy: ImagePolicy::default(),
            images: Images::default(),
            placements: Placements::default(),
            pending: Vec::new(),
            next_implicit_id: FIRST_IMPLICIT_ID,
            clock: 0,
            unplaced: BTreeSet::new(),
            generation: 0,
        }
    }
}

/// kitty 的 z 值换算成图层。
pub(crate) fn layer(z: i32) -> ImageLayer {
    if z < -1_073_741_824 {
        ImageLayer::BelowBackground
    } else if z < 0 {
        ImageLayer::BelowText
    } else {
        ImageLayer::AboveText
    }
}

/// 应答：`ESC _ G i=<id>[,I=<number>][,p=<placement>];<message> ESC \`。没有 i 和 I 时不应答，
/// q=1 不报成功，q=2 都不报。
fn reply(cmd: &Command, image_id: u32, message: &str) -> Option<Vec<u8>> {
    let ok = message == "OK";
    if cmd.quiet == 2 || (ok && cmd.quiet == 1) || (cmd.image_id == 0 && cmd.image_number == 0) {
        return None;
    }
    let mut s = String::from("\x1b_G");
    if image_id != 0 {
        s.push_str(&format!("i={image_id}"));
    }
    if cmd.image_number != 0 {
        if image_id != 0 {
            s.push(',');
        }
        s.push_str(&format!("I={}", cmd.image_number));
    }
    if cmd.placement_id != 0 {
        s.push_str(&format!(",p={}", cmd.placement_id));
    }
    s.push(';');
    s.push_str(message);
    s.push_str("\x1b\\");
    Some(s.into_bytes())
}

impl Graphics {
    /// 仓库里图片解出来的字节数，见 `Terminal::memory_stats`。
    pub(crate) fn stored_bytes(&self) -> usize {
        self.images.bytes
    }

    pub(crate) fn set_policy(&mut self, policy: ImagePolicy) {
        self.policy = policy;
        self.evict(0, 0);
    }

    /// 单条 APC 最多收多少字节（base64 是原始数据的 4/3）。
    pub(crate) fn max_apc_bytes(&self) -> usize {
        self.policy.max_total_bytes.saturating_mul(4) / 3 + 4096
    }

    fn touch(&mut self) {
        self.generation += 1;
    }

    /// 处理一条 APC `G` 命令（`body` 是 `G` 之后的部分）。
    pub(crate) fn command(&mut self, body: &[u8], ctx: &Ctx) -> Outcome {
        if !self.policy.enabled {
            return Outcome::default();
        }
        let cmd = match Command::parse(body) {
            Ok(c) => c,
            // 控制数据都解析不了，连 id 也拿不到，没法应答。
            Err(_) => return Outcome::default(),
        };
        self.placements.set_cell_px(ctx.cell_px);
        let out = self.run(cmd, ctx);
        self.sync_unplaced();
        out
    }

    fn run(&mut self, cmd: Command, ctx: &Ctx) -> Outcome {
        if cmd.image_id != 0 && cmd.image_number != 0 {
            return Outcome {
                reply: reply(
                    &cmd,
                    cmd.image_id,
                    "EINVAL: image ID and number are mutually exclusive",
                ),
                ..Default::default()
            };
        }

        // 分块传输的后续块：只带 m（和 q、i、I）。
        if !cmd.is_chunk_start()
            && let Some(i) = self.pending_for(&cmd)
        {
            return self.continue_chunk(i, cmd, ctx);
        }

        match cmd.action {
            b't' | b'T' | b'q' => {
                if cmd.more {
                    return self.start_chunk(cmd);
                }
                let mut payload = self.payload_for(&cmd);
                self.feed_new(&cmd, &mut payload, &cmd.payload);
                self.finish_transmission(cmd, payload, ctx)
            }
            b'p' => self.display(&cmd, ctx),
            b'd' => {
                self.delete(&cmd, ctx);
                Outcome::default()
            }
            // 动画（f、a、c）还不支持。
            b'f' | b'a' | b'c' => Outcome {
                reply: reply(&cmd, cmd.image_id, "EINVAL: unsupported action"),
                ..Default::default()
            },
            // 不认识的 action 和 libghostty 一样当作格式错误，不应答。
            _ => Outcome::default(),
        }
    }

    /// 一条很长的 APC 的控制数据收全了（`control` 是 `G` 和 `;` 之间的部分）：按 `command` 和 `run` 的
    /// 规则决定后面的 payload 交给谁。之后每收一段调 `stream_feed`，APC 结束时调 `stream_end`。
    pub(crate) fn stream_begin(&mut self, control: &[u8]) -> Stream {
        if !self.policy.enabled {
            return Stream::Discard;
        }
        let Ok(cmd) = Command::parse(control) else {
            return Stream::Discard;
        };
        if cmd.image_id != 0 && cmd.image_number != 0 {
            return Stream::Other(cmd);
        }
        if !cmd.is_chunk_start() && self.pending_for(&cmd).is_some() {
            return Stream::Continue {
                chunk: cmd,
                over: false,
            };
        }
        match cmd.action {
            b't' | b'T' | b'q' => {
                let payload = self.payload_for(&cmd);
                Stream::New(Box::new(Pending { cmd, payload }))
            }
            _ => Stream::Other(cmd),
        }
    }

    /// 一段 payload（base64 文本）。
    pub(crate) fn stream_feed(&mut self, s: &mut Stream, text: &[u8]) {
        match s {
            Stream::Discard | Stream::Other(_) => {}
            // 分块传输的第一块超过上限时，收完会报 EFBIG（`start_pending`），不用再解。
            Stream::New(p)
                if p.cmd.more && p.payload.received + text.len() > self.max_payload_text() =>
            {
                p.payload.skip(text.len());
            }
            Stream::New(p) => self.feed_new(&p.cmd, &mut p.payload, text),
            Stream::Continue { over: true, .. } => {}
            Stream::Continue { chunk, over } => {
                if let Some(i) = self.pending_for(chunk) {
                    *over = !self.feed_pending(i, text);
                }
            }
        }
    }

    /// APC 结束：`rest` 是最后一段 payload。结果和整条 APC 交给 `command` 相同。
    pub(crate) fn stream_end(&mut self, mut s: Stream, rest: &[u8], ctx: &Ctx) -> Outcome {
        self.stream_feed(&mut s, rest);
        self.placements.set_cell_px(ctx.cell_px);
        let out = match s {
            Stream::Discard => Outcome::default(),
            Stream::Other(cmd) => self.run(cmd, ctx),
            Stream::New(p) if p.cmd.more => self.start_pending(*p),
            Stream::New(p) => {
                let Pending { cmd, payload } = *p;
                self.finish_transmission(cmd, payload, ctx)
            }
            Stream::Continue { chunk, over } => match self.pending_for(&chunk) {
                Some(i) => self.end_chunk(i, chunk, over, ctx),
                None => self.run(chunk, ctx),
            },
        };
        self.sync_unplaced();
        out
    }

    /// APC 超过上限、整条丢掉时：分块传输的这一块已经交了一部分，这次传输接不上了，丢掉。
    pub(crate) fn stream_abort(&mut self, s: Stream) {
        if let Stream::Continue { chunk, .. } = s
            && let Some(i) = self.pending_for(&chunk)
        {
            self.pending.remove(i);
        }
    }

    fn pending_for(&self, cmd: &Command) -> Option<usize> {
        if cmd.image_id == 0 && cmd.image_number == 0 {
            return self.pending.len().checked_sub(1);
        }
        self.pending.iter().rposition(|p| {
            (cmd.image_id != 0 && p.cmd.image_id == cmd.image_id)
                || (cmd.image_number != 0 && p.cmd.image_number == cmd.image_number)
        })
    }

    /// 一个传输解出来的数据最多能长到多大：总上限减去其他进行中的传输占的（`except` 是它自己在
    /// `pending` 里的位置）。
    fn room(&self, except: Option<usize>) -> usize {
        let others: usize = (self.pending.iter().enumerate())
            .filter(|&(j, _)| Some(j) != except)
            .map(|(_, p)| p.payload.held())
            .sum();
        self.policy.max_total_bytes.saturating_sub(others)
    }

    /// 还没进 `pending` 的传输（`cmd` 的，一条命令发完的，或者分块传输的第一块）收到一段文本。和进行中的
    /// 传输合起来不能超过总上限，否则几个并发传输各自攒到上限就是好几倍的内存。放不下时挤掉进行中的传输
    /// （原来新传输开始时也是这样挤）：先挤它收完要替换掉的同一张图的旧传输，再从最老的挤起。挤完还放不下
    /// 就作废，收完报 EFBIG（一张图本身超过总上限，原来也是 EFBIG）。自己解出来的就已经超过总上限时不挤，
    /// 直接作废：怎么挤都放不下，挤掉的白白丢了。这里只看解出来的数据，不看还没解压的字节：解压停在中途时
    /// 两者加起来可能超过上限，挤掉别的以后照样解得完（`o=z` 解出来的受上限约束，走不到这一支）。
    fn feed_new(&mut self, cmd: &Command, payload: &mut Payload, text: &[u8]) {
        let mut fits = payload.push(text, self.room(None));
        while !fits && !self.pending.is_empty() && payload.decoded() <= self.policy.max_total_bytes
        {
            let i = self.replaced_by(cmd).unwrap_or(0);
            self.pending.remove(i);
            fits = payload.resume(self.room(None));
        }
        if !fits {
            payload.exceed();
        }
    }

    /// 分块传输的第一块 `cmd` 收完时要替换掉的、同一张图的旧传输（`start_pending`）。
    fn replaced_by(&self, cmd: &Command) -> Option<usize> {
        let image = cmd.image_id != 0 || cmd.image_number != 0;
        self.pending_for(cmd).filter(|_| cmd.more && image)
    }

    /// 这条命令要传的数据的解码器。RGB、RGBA 按宽高算出大小（`load` 里同样的校验通过时），用来预留空间
    /// 和定解压上限。
    fn payload_for(&self, cmd: &Command) -> Payload {
        let channels = match cmd.format {
            24 => 3,
            32 => 4,
            _ => 0,
        };
        let max_dim = self.policy.max_dimension;
        let expected = (channels > 0
            && cmd.width > 0
            && cmd.height > 0
            && cmd.width <= max_dim
            && cmd.height <= max_dim)
            .then(|| cmd.width as usize * cmd.height as usize * channels);
        Payload::new(
            cmd.medium == b'd',
            cmd.zlib,
            expected,
            self.policy.max_total_bytes,
        )
    }

    fn start_chunk(&mut self, cmd: Command) -> Outcome {
        let mut payload = self.payload_for(&cmd);
        self.feed_new(&cmd, &mut payload, &cmd.payload);
        self.start_pending(Pending { cmd, payload })
    }

    /// 分块传输的第一块收完了：记进进行中的传输。
    fn start_pending(&mut self, p: Pending) -> Outcome {
        let cmd = &p.cmd;
        if p.payload.received > self.max_payload_text() || p.payload.over() {
            return Outcome {
                reply: reply(cmd, cmd.image_id, "EFBIG: image too large"),
                ..Default::default()
            };
        }
        // 同一张图重新开始传输：丢掉旧的半截。
        if let Some(i) = self.replaced_by(cmd) {
            self.pending.remove(i);
        }
        if self.pending.len() >= MAX_PENDING {
            self.pending.remove(0);
        }
        // 和进行中的传输合起来不超过总上限：收的时候 `feed_new` 已经挤过了。
        self.pending.push(p);
        Outcome::default()
    }

    /// 一次传输累计的 base64 文本最多多长（解码后不超过总上限）。
    fn max_payload_text(&self) -> usize {
        self.policy.max_total_bytes.div_ceil(3).saturating_mul(4) + 8
    }

    fn continue_chunk(&mut self, i: usize, chunk: Command, ctx: &Ctx) -> Outcome {
        let over = !self.feed_pending(i, &chunk.payload);
        self.end_chunk(i, chunk, over, ctx)
    }

    /// 分块传输的后续块里的一段文本交给第 `i` 个进行中的传输。这个传输的文本超过上限，或者解出来的数据和
    /// 其他进行中的传输合起来超过总上限时，返回 false，这个传输作废（不挤别的：先开始的先收完）。
    fn feed_pending(&mut self, i: usize, text: &[u8]) -> bool {
        if self.pending[i].payload.received + text.len() > self.max_payload_text() {
            return false;
        }
        let room = self.room(Some(i));
        // 放不下时多占的不超过这一段解出来的，这一块结束时整个传输就删掉了（`end_chunk`）。
        self.pending[i].payload.push(text, room)
    }

    /// 分块传输的一个后续块收完了。`over`：这一块让进行中的传输合起来超过了总上限。
    fn end_chunk(&mut self, i: usize, chunk: Command, over: bool, ctx: &Ctx) -> Outcome {
        if over {
            let p = self.pending.remove(i);
            return Outcome {
                reply: reply(&p.cmd, p.cmd.image_id, "EFBIG: image too large"),
                ..Default::default()
            };
        }
        let p = &mut self.pending[i];
        if chunk.quiet != 0 {
            p.cmd.quiet = chunk.quiet;
        }
        if chunk.more {
            return Outcome::default();
        }
        let Pending { cmd, payload } = self.pending.remove(i);
        self.finish_transmission(cmd, payload, ctx)
    }

    fn finish_transmission(&mut self, cmd: Command, payload: Payload, ctx: &Ctx) -> Outcome {
        let data = match self.load(&cmd, payload) {
            Ok(d) => d,
            Err(msg) => {
                return Outcome {
                    reply: reply(&cmd, cmd.image_id, msg),
                    ..Default::default()
                };
            }
        };
        if cmd.action == b'q' {
            // 查询：校验通过就报成功，不保存。
            return Outcome {
                reply: reply(&cmd, cmd.image_id, "OK"),
                ..Default::default()
            };
        }
        let kitty_id = match cmd.image_id {
            0 if cmd.image_number != 0 => self.lowest_free_id(),
            0 => self.implicit_id(),
            id => id,
        };
        self.store(kitty_id, cmd.image_number, data);
        if cmd.action == b'T' {
            let mut shown = cmd.clone();
            shown.image_id = kitty_id;
            shown.image_number = 0;
            let mut out = self.display(&shown, ctx);
            // 应答里带上程序给的 I（如果有）。
            if out.reply.is_some() || cmd.image_id != 0 || cmd.image_number != 0 {
                let msg = out
                    .reply
                    .as_ref()
                    .map(|r| String::from_utf8_lossy(r).into_owned());
                let msg = msg
                    .as_deref()
                    .and_then(|m| m.split_once(';'))
                    .map(|(_, m)| m.trim_end_matches("\x1b\\").to_string());
                out.reply = reply(&cmd, kitty_id, msg.as_deref().unwrap_or("OK"));
            }
            return out;
        }
        Outcome {
            reply: reply(&cmd, kitty_id, "OK"),
            ..Default::default()
        }
    }

    /// 解出图片数据并校验，不保存。
    fn load(&self, cmd: &Command, payload: Payload) -> Result<ImageData, Error> {
        match cmd.medium {
            b'd' if payload.invalid() => return Err("EINVAL: invalid data"),
            b'd' => {}
            b'f' | b't' if !self.policy.allow_file => return Err("EINVAL: unsupported medium"),
            b's' if !self.policy.allow_shared_memory => return Err("EINVAL: unsupported medium"),
            // 允许了也还没实现（需要宿主提供文件和共享内存的读取，持锁时不能做 IO）。
            _ => return Err("EINVAL: unsupported medium"),
        }
        let (format, channels) = match cmd.format {
            24 => (ImageFormat::Rgb, 3),
            32 => (ImageFormat::Rgba, 4),
            100 => (ImageFormat::Png, 0),
            _ => return Err("EINVAL: unsupported format"),
        };
        let max = self.policy.max_total_bytes;
        let expected = if channels > 0 {
            if cmd.width == 0 || cmd.height == 0 {
                return Err("EINVAL: dimensions required");
            }
            if cmd.width > self.policy.max_dimension || cmd.height > self.policy.max_dimension {
                return Err("EINVAL: dimensions too large");
            }
            Some(cmd.width as usize * cmd.height as usize * channels)
        } else {
            None
        };
        // 压缩的数据在收的时候已经解压了（上限见 `payload_for`），这里只看结果。
        let bytes = payload.finish()?;
        if bytes.len() > max {
            return Err("EFBIG: image too large");
        }
        let (width, height) = match expected {
            Some(n) => {
                // ENODATA 只用于动画帧（还不支持）；整张图长度不对一律 EINVAL，和 libghostty 一样。
                if bytes.len() != n {
                    return Err("EINVAL: invalid data");
                }
                (cmd.width, cmd.height)
            }
            None => {
                let (w, h) = png::dimensions(&bytes).ok_or("EINVAL: invalid data")?;
                if w > self.policy.max_dimension || h > self.policy.max_dimension {
                    return Err("EINVAL: dimensions too large");
                }
                (w, h)
            }
        };
        Ok(ImageData {
            id: next_image_id(),
            format,
            width,
            height,
            data: bytes.into(),
        })
    }

    /// 只给了 I（image number）时分配的 id：最小的空闲 id，和 kitty、libghostty 一样。
    fn lowest_free_id(&self) -> u32 {
        self.images.lowest_free_id()
    }

    fn implicit_id(&mut self) -> u32 {
        loop {
            let id = self.next_implicit_id;
            self.next_implicit_id = self.next_implicit_id.wrapping_add(1).max(1);
            if !self.images.contains(id) {
                return id;
            }
        }
    }

    /// 保存图片。同一个 kitty id 再次传输时替换旧图（换新的 ImageId），按协议旧图的摆放一起删掉。
    fn store(&mut self, kitty_id: u32, number: u32, data: ImageData) {
        let size = data.data.len();
        self.clock += 1;
        self.drop_image(kitty_id);
        self.evict(size, 1);
        self.images.insert(Stored {
            kitty_id,
            number,
            data: Arc::new(data),
            last_used: self.clock,
            stored_at: self.clock,
        });
        self.unplaced.insert(kitty_id);
        self.touch();
    }

    /// 删掉一张图和它的全部摆放。
    fn drop_image(&mut self, kitty_id: u32) -> bool {
        if self.images.remove(kitty_id).is_none() {
            return false;
        }
        self.placements.remove_image(kitty_id);
        self.unplaced.remove(&kitty_id);
        self.touch();
        true
    }

    /// 最后一个摆放刚被删掉的图片记进 `unplaced`，返回这些图片。
    fn sync_unplaced(&mut self) -> Vec<u32> {
        let mut ids = self.placements.take_emptied();
        ids.retain(|&id| self.images.contains(id) && !self.placements.has_image(id));
        self.unplaced.extend(ids.iter().copied());
        ids
    }

    /// 给 `bytes` 字节、`count` 张新图腾地方：按最久没用到的顺序淘汰图片（连同摆放）。
    fn evict(&mut self, bytes: usize, count: usize) {
        while (self.images.bytes + bytes > self.policy.max_total_bytes
            || self.images.len() + count > MAX_IMAGES)
            && let Some(id) = self.images.oldest()
        {
            self.drop_image(id);
        }
    }

    fn image(&self, cmd: &Command) -> Option<&Stored> {
        if cmd.image_id != 0 {
            self.images.get(cmd.image_id)
        } else {
            // 按号码找：同号的取最新的一张。
            self.images.by_number(cmd.image_number)
        }
    }

    /// a=p（以及 a=T 的显示部分）。
    fn display(&mut self, cmd: &Command, ctx: &Ctx) -> Outcome {
        if cmd.image_id == 0 && cmd.image_number == 0 {
            return Outcome {
                reply: reply(cmd, 0, "EINVAL: image ID or number required"),
                ..Default::default()
            };
        }
        let Some(img) = self.image(cmd) else {
            return Outcome {
                reply: reply(cmd, cmd.image_id, "ENOENT: image not found"),
                ..Default::default()
            };
        };
        let (kitty_id, data) = (img.kitty_id, img.data.clone());
        if cmd.parent != (0, 0) {
            return Outcome {
                reply: reply(cmd, kitty_id, "ENOPARENT: parent image not found"),
                ..Default::default()
            };
        }
        let (x, y) = (cmd.src.0.min(data.width), cmd.src.1.min(data.height));
        let w = if cmd.src.2 == 0 {
            data.width - x
        } else {
            cmd.src.2.min(data.width - x)
        };
        let h = if cmd.src.3 == 0 {
            data.height - y
        } else {
            cmd.src.3.min(data.height - y)
        };
        let src = PixelRect {
            x,
            y,
            width: w,
            height: h,
        };
        let offset_px = (
            cmd.offset.0.min(u16::MAX as u32) as u16,
            cmd.offset.1.min(u16::MAX as u32) as u16,
        );
        let req = (cmd.cols, cmd.rows);
        let Geometry { cols, rows, .. } = geometry(req, src, offset_px, ctx.cell_px);
        let p = Placement {
            kitty_id,
            placement_id: cmd.placement_id,
            alt: ctx.alt,
            virtual_placement: cmd.virtual_placement,
            anchor_row: ctx.cursor.0,
            col: ctx.cursor.1,
            offset_px,
            req,
            src,
            z: cmd.z,
            seq: 0,
        };
        // 同一张图、同一个摆放 id：替换原来的摆放。
        if cmd.placement_id != 0 {
            self.placements
                .remove_pid(ctx.alt, kitty_id, cmd.placement_id);
        }
        while self.placements.len() >= MAX_PLACEMENTS {
            self.placements.remove_oldest();
        }
        let virtual_placement = p.virtual_placement;
        self.placements.push(p);
        self.unplaced.remove(&kitty_id);
        self.clock += 1;
        self.images.touch(kitty_id, self.clock);
        self.touch();
        let mut out = Outcome {
            reply: reply(cmd, kitty_id, "OK"),
            ..Default::default()
        };
        // 光标移到图片右边、最后一行（C=1 不动；虚拟摆放不动）。到了右边界就折到下一行行首。
        if !cmd.no_cursor_move && !virtual_placement {
            let target = ctx.cursor.1 as usize + cols as usize;
            let wraps = target >= ctx.cols as usize;
            out.cursor_down = (rows as usize).saturating_sub(1) + wraps as usize;
            out.cursor_col = Some(if wraps { 0 } else { target as u16 });
        }
        out
    }

    /// a=d。小写只删摆放，大写顺带删掉不再被摆放的图片数据。
    fn delete(&mut self, cmd: &Command, ctx: &Ctx) {
        let free = cmd.delete.is_ascii_uppercase();
        let what = cmd.delete.to_ascii_lowercase();
        let (cx, cy) = (
            cmd.raw_xy.0.saturating_sub(1),
            cmd.raw_xy.1.saturating_sub(1),
        );
        let alt = ctx.alt;
        // 按位置删的行：p、q、y 是屏幕上的第 y 行，c 是光标所在行。
        let row = ctx.active_top + cy as u64;
        let image_by_number = (what == b'n')
            .then(|| self.image(cmd).map(|s| s.kitty_id))
            .flatten();
        let cell = |row, col, z| Hit::Cell { row, col, z };
        let pl = &mut self.placements;
        let removed = match what {
            b'a' => pl.remove_direct(alt),
            b'i' => pl.remove_image_on(alt, cmd.image_id, cmd.placement_id),
            b'n' => image_by_number.map_or(0, |id| pl.remove_image_on(alt, id, cmd.placement_id)),
            b'c' => pl.remove_hits(alt, cell(ctx.cursor.0, ctx.cursor.1 as u32, None)),
            b'p' => pl.remove_hits(alt, cell(row, cx, None)),
            b'q' => pl.remove_hits(alt, cell(row, cx, Some(cmd.z))),
            b'x' => pl.remove_hits(alt, Hit::Col(cx)),
            b'y' => pl.remove_hits(alt, Hit::Row(row)),
            b'z' => pl.remove_hits(alt, Hit::Z(cmd.z)),
            b'r' => pl.remove_images_in(alt, cmd.raw_xy.0, cmd.raw_xy.1),
            _ => 0,
        };
        if removed > 0 {
            self.touch();
        }
        // 大写：删掉因此不再有摆放的图片；按 id / 号码 / 范围删时，本来就没有摆放的也删。d=A 不删
        // 从没摆放过的图（和 libghostty 的 deleteVisiblePlacements 一样）。
        let mut doomed = self.sync_unplaced();
        if !free {
            return;
        }
        let (lo, hi) = cmd.raw_xy;
        match what {
            b'i' if cmd.placement_id == 0 => doomed.push(cmd.image_id),
            b'n' => doomed.extend(image_by_number),
            b'r' if lo <= hi => doomed.extend(self.unplaced.range(lo..=hi).copied()),
            _ => {}
        }
        for id in doomed {
            if self.unplaced.contains(&id) {
                self.drop_image(id);
            }
        }
    }

    /// ED 2：删掉和屏幕（从 `top` 起）相交的直接摆放，再删掉没有摆放的图片（和 libghostty 一样）。
    pub(crate) fn clear_screen(&mut self, alt: bool, top: u64, cell_px: (u16, u16)) {
        self.placements.set_cell_px(cell_px);
        if self.placements.remove_ending_after(alt, top) > 0 {
            self.touch();
        }
        self.sync_unplaced();
        for id in std::mem::take(&mut self.unplaced) {
            self.drop_image(id);
        }
    }

    /// ⌘K：和 `a=d,d=A` 一样（libghostty 的 `clearScreen` 也是这样），删掉这个屏幕上全部直接
    /// 摆放，再删掉因此不再有摆放的图片。从没摆放过的图片、虚拟摆放（Unicode placeholder）不动。
    pub(crate) fn delete_all(&mut self, alt: bool) {
        if self.placements.remove_direct(alt) > 0 {
            self.touch();
        }
        for id in self.sync_unplaced() {
            self.drop_image(id);
        }
    }

    /// ED 3：删掉锚点在 scrollback 里（`top` 之前）的直接摆放。调用前先 `prune`。没有 scrollback
    /// 的屏幕规则同 `prune`。
    pub(crate) fn clear_history(&mut self, alt: bool, scrollback: bool, top: u64) {
        if self.remove_above(alt, scrollback, top) > 0 {
            self.touch();
        }
        self.sync_unplaced();
    }

    /// 删掉滚出 `first`（最老一行的稳定编号）上方、再也看不到的直接摆放。有 scrollback 时按锚点：
    /// 锚点所在行被修剪掉就删。没有 scrollback 时（alt screen，或者主屏的 scrollback 设成 0）按
    /// 结束行：整张图都滚出屏幕才删，还在屏幕上的下半截照画（差异清单 alt-image-scrolled-off）。
    /// 按锚点的话，图的上沿一滚出屏幕整张图就没了。
    fn remove_above(&mut self, alt: bool, scrollback: bool, first: u64) -> usize {
        if scrollback {
            self.placements.remove_anchored_before(alt, first)
        } else {
            self.placements.remove_ending_by(alt, first)
        }
    }

    /// 滚出最老一行上方的摆放删掉（规则见 `remove_above`）。每条图片命令、每次快照都会调用：按索引只看被修剪的那些，
    /// 不扫全表（审查发现原先这里让持续发小图变成 O(n²)）。同时按当前格子尺寸更新缓存的几何。
    pub(crate) fn prune(
        &mut self,
        alt: bool,
        scrollback: bool,
        first_stable: u64,
        cell_px: (u16, u16),
    ) {
        self.placements.set_cell_px(cell_px);
        if self.remove_above(alt, scrollback, first_stable) > 0 {
            self.touch();
        }
        self.sync_unplaced();
    }

    /// 格子像素尺寸变了：按新尺寸重算摆放的几何。resize 时马上调，不等下一次 `prune`，否则在那之前
    /// 整份快照还按旧的结束行查摆放。
    pub(crate) fn set_cell_px(&mut self, cell_px: (u16, u16)) {
        self.placements.set_cell_px(cell_px);
    }

    /// `alt` 屏幕上还有没有锚点早于 `first` 的直接摆放。有 scrollback 时 `prune` 之后应当没有。
    pub(crate) fn anchored_before(&self, alt: bool, first: u64) -> bool {
        self.placements.any_anchored_before(alt, first)
    }

    /// RIS：图片和摆放全部清掉。
    pub(crate) fn reset(&mut self) {
        let policy = self.policy;
        if !self.images.is_empty() || !self.placements.is_empty() {
            *self = Graphics {
                policy,
                generation: self.generation + 1,
                ..Graphics::default()
            };
        }
        self.pending.clear();
    }

    /// 视口里的直接摆放。`top` 是视口第 0 行的稳定编号；锚点早于 `first_kept` 的不算。有 scrollback
    /// 时调用方传最老一行的编号（锚点所在的行已经被修剪掉的不画），没有 scrollback 时传 0（还没整张
    /// 滚出去的照画，见 `remove_above`）。增量快照刚 `prune` 过，这个过滤不会去掉什么；
    /// `snapshot_full` 不改状态、不 prune，靠它和增量快照保持一致。
    pub(crate) fn visible(
        &self,
        alt: bool,
        top: u64,
        first_kept: u64,
        rows: u16,
        cell_px: (u16, u16),
        out: &mut Vec<ImagePlacement>,
    ) {
        for (p, _) in self
            .placements
            .on_rows(alt, top, top + rows as u64)
            .into_iter()
            .filter(|(p, _)| p.anchor_row >= first_kept)
        {
            let g = p.geometry(cell_px);
            let row = p.anchor_row as i64 - top as i64;
            let Some(img) = self.images.get(p.kitty_id) else {
                continue;
            };
            out.push(ImagePlacement {
                image: img.data.clone(),
                row: row as i32,
                col: p.col as i32,
                offset_px: clamp_offset(p.offset_px, cell_px),
                size_px: g.size_px,
                cols: g.cols,
                rows: g.rows,
                src: p.src,
                layer: layer(p.z),
                z: p.z,
            });
        }
    }

    /// Unicode placeholder 用的虚拟摆放：图片、占几列几行、z。`placement_id` 为 0 时取这张图最新的虚拟摆放。
    pub(crate) fn virtual_placement(
        &self,
        kitty_id: u32,
        placement_id: u32,
        cell_px: (u16, u16),
    ) -> Option<(Arc<ImageData>, u16, u16, i32)> {
        let (p, _) = self.placements.latest_virtual(kitty_id, placement_id)?;
        let img = self.images.get(kitty_id)?;
        let g = p.geometry(cell_px);
        Some((img.data.clone(), g.cols, g.rows, p.z))
    }

    /// 屏幕 `alt` 上直接摆放的锚点（行的稳定编号, 列），去重。resize 时跟着内容换算。
    pub(crate) fn anchors(&self, alt: bool) -> Vec<(u64, u16)> {
        self.placements.anchors(alt)
    }

    /// reflow 之后把屏幕 `alt` 上的锚点换到新位置；`moved` 里没有的不动。
    pub(crate) fn remap_anchors(&mut self, alt: bool, moved: &FxHashMap<(u64, u16), (u64, u16)>) {
        self.placements.remap_anchors(alt, |row, col| {
            moved.get(&(row, col)).copied().unwrap_or((row, col))
        });
    }

    pub(crate) fn has_placements(&self) -> bool {
        !self.placements.is_empty()
    }

    /// 差分测试用：仓库里的全部图片，按 id 排序。
    pub(crate) fn image_infos(&self) -> Vec<KittyImageInfo> {
        let mut out: Vec<_> = self
            .images
            .values()
            .map(|s| KittyImageInfo {
                id: s.kitty_id,
                number: s.number,
                width: s.data.width,
                height: s.data.height,
            })
            .collect();
        out.sort_by_key(|i| i.id);
        out
    }

    /// 差分测试用：`alt` 屏幕上的全部摆放（包括虚拟的、不在视口里的），`top` 是视口第 0 行的稳定编号。
    /// 直接摆放按 `first_kept` 过滤，规则和 `visible` 相同：还没 prune 时也不报锚点已修剪的摆放。
    pub(crate) fn placement_infos(
        &self,
        alt: bool,
        top: u64,
        first_kept: u64,
        cell_px: (u16, u16),
    ) -> Vec<KittyPlacementInfo> {
        let mut out: Vec<_> = self
            .placements
            .iter()
            .filter(|p| p.alt == alt && (p.virtual_placement || p.anchor_row >= first_kept))
            .map(|p| {
                let g = p.geometry(cell_px);
                KittyPlacementInfo {
                    image_id: p.kitty_id,
                    placement_id: p.placement_id,
                    is_virtual: p.virtual_placement,
                    offset_px: (p.offset_px.0 as u32, p.offset_px.1 as u32),
                    src: (p.src.x, p.src.y, p.src.width, p.src.height),
                    z: p.z,
                    viewport: (!p.virtual_placement)
                        .then(|| (p.col as i32, (p.anchor_row as i64 - top as i64) as i32)),
                    size_px: g.size_px,
                    grid: (g.cols as u32, g.rows as u32),
                }
            })
            .collect();
        out.sort_by_key(|p| (p.image_id, p.placement_id, p.viewport));
        out
    }

    /// 进行中的传输计入总上限的字节数（`Payload::held` 的口径）和总上限。
    #[cfg(test)]
    pub(crate) fn in_flight_bytes(&self) -> (usize, usize) {
        let held = self.pending.iter().map(|p| p.payload.held()).sum();
        (held, self.policy.max_total_bytes)
    }

    #[cfg(test)]
    pub(crate) fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
        png::dimensions(data)
    }

    #[cfg(test)]
    pub(crate) fn image_bytes(&self, kitty_id: u32) -> Option<&[u8]> {
        self.images.get(kitty_id).map(|s| &s.data.data[..])
    }

    #[cfg(test)]
    pub(crate) fn image_count(&self) -> usize {
        self.images.len()
    }

    #[cfg(test)]
    pub(crate) fn placement_count(&self) -> usize {
        self.placements.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_follows_kitty_rules() {
        let src = PixelRect {
            x: 0,
            y: 0,
            width: 10,
            height: 20,
        };
        let g = |req, offset| geometry(req, src, offset, (8, 16));
        let geo = |w, h, cols, rows| Geometry {
            size_px: (w, h),
            cols,
            rows,
        };
        // 原始尺寸；偏移算进覆盖格数。
        assert_eq!(g((0, 0), (0, 0)), geo(10, 20, 2, 2));
        assert_eq!(g((0, 0), (7, 15)), geo(10, 20, 3, 3));
        // c、r 都给：减去偏移，格数就是 c、r。
        assert_eq!(g((3, 2), (0, 0)), geo(24, 32, 3, 2));
        assert_eq!(g((3, 2), (3, 5)), geo(21, 27, 3, 2));
        // 只给 r：高是 r×格高 − Y，宽按比例四舍五入（43×10/20 = 21.5 → 22）。
        assert_eq!(g((0, 3), (3, 5)), geo(22, 43, 4, 3));
        // 只给 c：宽是 c×格宽 − X，高按比例。
        assert_eq!(g((2, 0), (0, 0)), geo(16, 32, 2, 2));
        // 偏移超过格子尺寸时夹到格子尺寸减 1。
        assert_eq!(g((3, 2), (100, 100)), geo(17, 17, 3, 2));
        // 格子尺寸为 0 也不 panic。
        let _ = geometry((3, 2), src, (5, 5), (0, 0));
    }
}
