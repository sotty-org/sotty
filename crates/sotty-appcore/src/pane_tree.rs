//! 一个 tab 里的 pane 树（`docs/design/splits.md` §4）：只管结构、焦点、放大和布局，不持有 PTY、
//! 内核和 `PaneView`，可以单独测试。
//!
//! 布局按物理像素取整：pane 的矩形和分隔线都落在整像素上，网格 origin 也就是整数，渲染器
//! （`Frame::pane`）把逻辑像素乘回 scale 后不会差半个像素。

use sotty_render::ui::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneId(u64);

impl PaneId {
    /// 交给前端的编号（BEGIN_PANE_DRAG，C ABI 的 `uint64_t`）。
    pub const fn get(self) -> u64 {
        self.0
    }

    /// 前端传回来的编号。不保证还在：Session 按它找 pane，找不到就不做。
    pub const fn from_raw(raw: u64) -> Self {
        PaneId(raw)
    }
}

/// 分配 [`PaneId`]：全局一份，pane 以后拖到别的 tab 时不用换号。
#[derive(Debug, Default)]
pub struct PaneIds {
    next: u64,
}

impl PaneIds {
    pub fn alloc(&mut self) -> PaneId {
        let id = PaneId(self.next);
        self.next += 1;
        id
    }
}

/// 子节点的排列方向：`LeftRight` 是左右排（竖分隔线），`TopBottom` 是上下排（横分隔线）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    LeftRight,
    TopBottom,
}

/// 新 pane 出现在哪一边。⌘D 是 Right，⌘⇧D 是 Down；Left、Up 只在菜单里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDir {
    Right,
    Down,
    Left,
    Up,
}

impl SplitDir {
    fn axis(self) -> Axis {
        match self {
            SplitDir::Right | SplitDir::Left => Axis::LeftRight,
            SplitDir::Down | SplitDir::Up => Axis::TopBottom,
        }
    }

    /// 新 pane 放在 a（左、上）的位置
    fn new_first(self) -> bool {
        matches!(self, SplitDir::Left | SplitDir::Up)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn axis(self) -> Axis {
        match self {
            Direction::Left | Direction::Right => Axis::LeftRight,
            Direction::Up | Direction::Down => Axis::TopBottom,
        }
    }

    /// 往右、往下（坐标变大的方向）
    fn forward(self) -> bool {
        matches!(self, Direction::Right | Direction::Down)
    }
}

/// 布局需要的参数，逻辑像素。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutParams {
    pub area: Rect,
    /// 物理像素 / 逻辑像素
    pub scale: f32,
    /// 分隔线的粗细，至少画 1 个物理像素
    pub divider: f32,
    /// 一个 pane 的最小尺寸（10 列 × 3 行，加上 padding），由 app 按格子大小算好
    pub min: (f32, f32),
}

/// 分隔线可以拖动的范围：画出来的线两边各加这么多（逻辑像素）
pub const DIVIDER_HIT: f32 = 3.0;

/// pane 在树里最多嵌套几层（根是第 0 层）。[`DividerId`] 用 u64 记路径，这里留足余量；
/// 超过时 [`PaneTree::split`] 像空间不够一样拒绝
pub const MAX_DEPTH: usize = 32;

/// 分隔线在树里的编号：从根走到这个 split 节点的路径（第 k 位是 1 表示第 k 步走 b）。
/// 树改了以后会失效；拖动期间树不会变。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DividerId {
    bits: u64,
    depth: u8,
}

impl DividerId {
    const ROOT: DividerId = DividerId { bits: 0, depth: 0 };

    fn child(self, b: bool) -> DividerId {
        DividerId {
            bits: self.bits | (u64::from(b) << self.depth),
            depth: self.depth + 1,
        }
    }

    /// 第 k 步走不走 b
    fn step(self, k: u8) -> bool {
        self.bits >> k & 1 == 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Divider {
    pub id: DividerId,
    pub axis: Axis,
    /// 画出来的矩形
    pub rect: Rect,
    /// 可以拖动的范围（比 rect 宽）
    pub hit: Rect,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Layout {
    /// 树的顺序
    pub panes: Vec<(PaneId, Rect)>,
    pub dividers: Vec<Divider>,
}

impl Layout {
    /// 鼠标下的 pane（逻辑像素）。落在分隔线上时是 None
    pub fn pane_at(&self, x: f32, y: f32) -> Option<PaneId> {
        self.panes
            .iter()
            .find(|(_, r)| contains(*r, x, y))
            .map(|(id, _)| *id)
    }

    /// 鼠标下可以拖动的分隔线。几条的拖动范围重叠时（交叉处）取树里最深的那条。`dividers` 按
    /// 中序排（a 子树的线在父节点的线前面），不能按位置取
    pub fn divider_at(&self, x: f32, y: f32) -> Option<&Divider> {
        self.dividers
            .iter()
            .filter(|d| contains(d.hit, x, y))
            .max_by_key(|d| d.id.depth)
    }

    pub fn rect_of(&self, id: PaneId) -> Option<Rect> {
        self.panes.iter().find(|(p, _)| *p == id).map(|(_, r)| *r)
    }
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Leaf(PaneId),
    /// `ratio` 是 a 在扣掉分隔线以后占的比例
    Split {
        axis: Axis,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

/// 物理像素的矩形：整数值，用 f32 存
#[derive(Debug, Clone, Copy, PartialEq)]
struct Px {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Px {
    fn len(&self, axis: Axis) -> f32 {
        match axis {
            Axis::LeftRight => self.w,
            Axis::TopBottom => self.h,
        }
    }

    fn start(&self, axis: Axis) -> f32 {
        match axis {
            Axis::LeftRight => self.x,
            Axis::TopBottom => self.y,
        }
    }

    /// 沿 axis 切成 a、分隔线、b 三段，a 长 `a_len`
    fn cut(self, axis: Axis, a_len: f32, div: f32) -> (Px, Px, Px) {
        match axis {
            Axis::LeftRight => (
                Px { w: a_len, ..self },
                Px {
                    x: self.x + a_len,
                    w: div,
                    ..self
                },
                Px {
                    x: self.x + a_len + div,
                    w: (self.w - a_len - div).max(0.0),
                    ..self
                },
            ),
            Axis::TopBottom => (
                Px { h: a_len, ..self },
                Px {
                    y: self.y + a_len,
                    h: div,
                    ..self
                },
                Px {
                    y: self.y + a_len + div,
                    h: (self.h - a_len - div).max(0.0),
                    ..self
                },
            ),
        }
    }

    fn logical(self, s: f32) -> Rect {
        Rect::new(self.x / s, self.y / s, self.w / s, self.h / s)
    }
}

/// 换算成物理像素用的量
struct Metrics {
    area: Px,
    div: f32,
    min: (f32, f32),
}

impl Metrics {
    fn new(p: &LayoutParams) -> Metrics {
        let s = p.scale;
        let (x0, y0) = ((p.area.x * s).round(), (p.area.y * s).round());
        let (x1, y1) = (
            ((p.area.x + p.area.w) * s).round(),
            ((p.area.y + p.area.h) * s).round(),
        );
        Metrics {
            area: Px {
                x: x0,
                y: y0,
                w: (x1 - x0).max(0.0),
                h: (y1 - y0).max(0.0),
            },
            div: (p.divider * s).round().max(1.0),
            // min 常常是 app 用物理像素除以 scale 得来的，乘回去会多出一点浮点误差，ceil 就多 1 px
            min: ((p.min.0 * s - 1e-3).ceil(), (p.min.1 * s - 1e-3).ceil()),
        }
    }

    fn min_len(&self, axis: Axis) -> f32 {
        match axis {
            Axis::LeftRight => self.min.0,
            Axis::TopBottom => self.min.1,
        }
    }
}

impl Node {
    fn leaves(&self, out: &mut Vec<PaneId>) {
        match self {
            Node::Leaf(id) => out.push(*id),
            Node::Split { a, b, .. } => {
                a.leaves(out);
                b.leaves(out);
            }
        }
    }

    fn first_leaf(&self) -> PaneId {
        match self {
            Node::Leaf(id) => *id,
            Node::Split { a, .. } => a.first_leaf(),
        }
    }

    fn last_leaf(&self) -> PaneId {
        match self {
            Node::Leaf(id) => *id,
            Node::Split { b, .. } => b.last_leaf(),
        }
    }

    fn contains(&self, id: PaneId) -> bool {
        match self {
            Node::Leaf(p) => *p == id,
            Node::Split { a, b, .. } => a.contains(id) || b.contains(id),
        }
    }

    /// 最深的叶子在第几层（自己是第 0 层）
    fn depth(&self) -> usize {
        match self {
            Node::Leaf(_) => 0,
            Node::Split { a, b, .. } => 1 + a.depth().max(b.depth()),
        }
    }

    /// 叶子 `x`、`y` 互换
    fn swap(&mut self, x: PaneId, y: PaneId) {
        match self {
            Node::Leaf(p) if *p == x => *p = y,
            Node::Leaf(p) if *p == y => *p = x,
            Node::Leaf(_) => {}
            Node::Split { a, b, .. } => {
                a.swap(x, y);
                b.swap(x, y);
            }
        }
    }

    /// 沿 axis 最少要多长（物理像素）：同方向的 split 两边加起来，另一个方向取大的
    fn min_len(&self, axis: Axis, m: &Metrics) -> f32 {
        match self {
            Node::Leaf(_) => m.min_len(axis),
            Node::Split {
                axis: own, a, b, ..
            } => {
                let (la, lb) = (a.min_len(axis, m), b.min_len(axis, m));
                if *own == axis {
                    la + m.div + lb
                } else {
                    la.max(lb)
                }
            }
        }
    }

    /// 同方向连着的这一串 split 的成员（叶子，或者另一个方向的子树）沿 axis 的最小长度，从前往后
    fn chain_mins(&self, axis: Axis, m: &Metrics, out: &mut Vec<f32>) {
        match self {
            Node::Split {
                axis: own, a, b, ..
            } if *own == axis => {
                a.chain_mins(axis, m, out);
                b.chain_mins(axis, m, out);
            }
            _ => out.push(self.min_len(axis, m)),
        }
    }

    /// 按每个成员分到的长度（物理像素，从前往后）设这一串 split 的比例，返回这个节点占的长度
    fn set_chain(&mut self, axis: Axis, shares: &[f32], next: &mut usize, div: f32) -> f32 {
        match self {
            Node::Split {
                axis: own,
                ratio,
                a,
                b,
            } if *own == axis => {
                let la = a.set_chain(axis, shares, next, div);
                let lb = b.set_chain(axis, shares, next, div);
                if la + lb > 0.0 {
                    *ratio = la / (la + lb);
                }
                la + div + lb
            }
            _ => {
                *next += 1;
                shares[*next - 1]
            }
        }
    }

    /// 等分这个 split 和它下面同方向的子树（`rect` 是这个节点占的矩形）；`all` 时也进入不同方向的
    /// 子树。同方向连着的一串 split 当成一排成员一起分（注水）：先每个成员等分，分到的比自己的
    /// 最小长度小的固定成最小长度，剩下的在其余成员之间再等分，直到不变。所以一个成员放不下时，
    /// 缺口由其余成员平摊，和它排在第几个无关
    fn equalize(&mut self, rect: Px, m: &Metrics, all: bool) {
        let Node::Split { axis, .. } = self else {
            return;
        };
        let axis = *axis;
        let mut mins = Vec::new();
        self.chain_mins(axis, m, &mut mins);
        let n = mins.len();
        let avail = (rect.len(axis) - (n - 1) as f32 * m.div).max(0.0);
        let mut fixed = vec![false; n];
        let mut shares = vec![avail / n as f32; n];
        loop {
            let free = fixed.iter().filter(|f| !**f).count();
            if free == 0 {
                // 全都放不下：按最小长度的比例分
                shares.clone_from(&mins);
                break;
            }
            let rest: f32 = avail
                - mins
                    .iter()
                    .zip(&fixed)
                    .filter(|(_, f)| **f)
                    .map(|(min, _)| min)
                    .sum::<f32>();
            let each = rest / free as f32;
            let mut changed = false;
            for i in 0..n {
                if fixed[i] {
                    shares[i] = mins[i];
                } else if each < mins[i] {
                    fixed[i] = true;
                    changed = true;
                } else {
                    shares[i] = each;
                }
            }
            if !changed {
                break;
            }
        }
        self.set_chain(axis, &shares, &mut 0, m.div);
        if all {
            self.equalize_members(axis, rect, m);
        }
    }

    /// 按新的比例往下切出这一串的每个成员，各自（另一个方向的 split）再等分
    fn equalize_members(&mut self, axis: Axis, rect: Px, m: &Metrics) {
        match self {
            Node::Split {
                axis: own,
                ratio,
                a,
                b,
            } if *own == axis => {
                let (ra, _, rb) = rect.cut(axis, a_len(rect, axis, *ratio, m.div), m.div);
                a.equalize_members(axis, ra, m);
                b.equalize_members(axis, rb, m);
            }
            _ => self.equalize(rect, m, true),
        }
    }

    /// 一路往下，把同方向的 split 夹到两边都不小于最小长度（`rect` 是这个节点占的矩形）。挪分隔线
    /// 以后用：只看子树合起来的最小长度不够，子树里的比例不变时，里面的 pane 照样会被压到最小以下
    fn fit(&mut self, rect: Px, m: &Metrics) {
        if let Node::Split { axis, ratio, a, b } = self {
            let avail = (rect.len(*axis) - m.div).max(0.0);
            let (lo, hi) = (a.min_len(*axis, m), avail - b.min_len(*axis, m));
            let now = a_len(rect, *axis, *ratio, m.div);
            if avail > 0.0 && lo <= hi && !(lo..=hi).contains(&now) {
                *ratio = now.clamp(lo, hi) / avail;
            }
            let (ra, _, rb) = rect.cut(*axis, a_len(rect, *axis, *ratio, m.div), m.div);
            a.fit(ra, m);
            b.fit(rb, m);
        }
    }

    fn layout(&self, rect: Px, path: DividerId, m: &Metrics, s: f32, out: &mut Layout) {
        match self {
            Node::Leaf(id) => out.panes.push((*id, rect.logical(s))),
            Node::Split { axis, ratio, a, b } => {
                let (ra, d, rb) = rect.cut(*axis, a_len(rect, *axis, *ratio, m.div), m.div);
                a.layout(ra, path.child(false), m, s, out);
                let hit = DIVIDER_HIT * s;
                let hit_px = match axis {
                    Axis::LeftRight => Px {
                        x: d.x - hit,
                        w: d.w + 2.0 * hit,
                        ..d
                    },
                    Axis::TopBottom => Px {
                        y: d.y - hit,
                        h: d.h + 2.0 * hit,
                        ..d
                    },
                };
                out.dividers.push(Divider {
                    id: path,
                    axis: *axis,
                    rect: d.logical(s),
                    hit: hit_px.logical(s),
                });
                b.layout(rb, path.child(true), m, s, out);
            }
        }
    }

    /// 从根到 `id` 这个叶子经过的 split：(编号, 叶子在不在 b 里)，根在前
    fn path_to(&self, id: PaneId) -> Option<Vec<(DividerId, bool)>> {
        let mut path = Vec::new();
        let mut node = self;
        let mut at = DividerId::ROOT;
        loop {
            match node {
                Node::Leaf(p) => return (*p == id).then_some(path),
                Node::Split { a, b, .. } => {
                    let in_b = b.contains(id);
                    if !in_b && !a.contains(id) {
                        return None;
                    }
                    path.push((at, in_b));
                    at = at.child(in_b);
                    node = if in_b { b } else { a };
                }
            }
        }
    }
}

/// a 的长度：按比例分扣掉分隔线以后的长度，取整到像素
fn a_len(rect: Px, axis: Axis, ratio: f32, div: f32) -> f32 {
    let avail = (rect.len(axis) - div).max(0.0);
    (avail * ratio).round().clamp(0.0, avail)
}

/// [`PaneTree::close`] 的结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseOutcome {
    /// 关掉了，带上新的焦点
    Closed(PaneId),
    /// 这是最后一个 pane：树不变，由调用方关 tab
    Last,
    /// id 不在树里（比如已经关过）：什么都不改，调用方也不要关 tab
    NotFound,
}

/// 平铺的分屏（会话恢复存的就是它）：按前序排，split 后面先是 a 那一半，再是 b 那一半。
#[derive(Debug, Clone, PartialEq)]
pub enum Flat<L> {
    Split { axis: Axis, ratio: f32 },
    Leaf(L),
}

/// `items` 正好还原成一棵树：项数不多不少，每个 split 后面两半都在，叶子不深于 [`MAX_DEPTH`]
/// 层，比例在 0 和 1 之间（不含）。不递归，项数再多也不会把栈用完。
pub fn flat_is_tree<L>(items: &[Flat<L>]) -> bool {
    // 还在等的位置，各在第几层。
    let mut open = vec![0];
    for item in items {
        let Some(depth) = open.pop() else {
            return false;
        };
        if let Flat::Split { ratio, .. } = item {
            if depth >= MAX_DEPTH || !(*ratio > 0.0 && *ratio < 1.0) {
                return false;
            }
            open.extend([depth + 1, depth + 1]);
        }
    }
    open.is_empty()
}

/// 一个 tab 的 pane 树。
#[derive(Debug, Clone, PartialEq)]
pub struct PaneTree {
    root: Node,
    focused: PaneId,
    zoomed: bool,
}

impl PaneTree {
    pub fn new(first: PaneId) -> PaneTree {
        PaneTree {
            root: Node::Leaf(first),
            focused: first,
            zoomed: false,
        }
    }

    pub fn focused(&self) -> PaneId {
        self.focused
    }

    /// 平铺成 [`Flat`]（会话恢复）。
    pub fn flatten(&self) -> Vec<Flat<PaneId>> {
        fn walk(node: &Node, out: &mut Vec<Flat<PaneId>>) {
            match node {
                Node::Leaf(id) => out.push(Flat::Leaf(*id)),
                Node::Split { axis, ratio, a, b } => {
                    out.push(Flat::Split {
                        axis: *axis,
                        ratio: *ratio,
                    });
                    walk(a, out);
                    walk(b, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &mut out);
        out
    }

    /// 从 [`PaneTree::flatten`] 的结果还原。`focused` 不在树里时焦点给第一个 pane；只有一个
    /// pane 时不放大。还原不成一棵树（[`flat_is_tree`]）、有重复的 pane 时是 None。
    pub fn from_flat(
        items: &[Flat<PaneId>],
        focused: Option<PaneId>,
        zoomed: bool,
    ) -> Option<Self> {
        if !flat_is_tree(items) {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        // 倒着走：碰到 split 时栈顶是 a 那一半，下面是 b 那一半。
        let mut built: Vec<Node> = Vec::new();
        for item in items.iter().rev() {
            match item {
                Flat::Leaf(id) => {
                    if !seen.insert(*id) {
                        return None;
                    }
                    built.push(Node::Leaf(*id));
                }
                Flat::Split { axis, ratio } => {
                    let a = Box::new(built.pop()?);
                    let b = Box::new(built.pop()?);
                    built.push(Node::Split {
                        axis: *axis,
                        ratio: *ratio,
                        a,
                        b,
                    });
                }
            }
        }
        let root = built.pop()?;
        let focused = focused
            .filter(|id| seen.contains(id))
            .unwrap_or_else(|| root.first_leaf());
        let single = matches!(root, Node::Leaf(_));
        Some(PaneTree {
            root,
            focused,
            zoomed: zoomed && !single,
        })
    }

    pub fn len(&self) -> usize {
        self.panes().len()
    }

    /// 至少有一个 pane，永远不空；有这个方法只是为了满足 clippy 的 `len_without_is_empty`
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn contains(&self, id: PaneId) -> bool {
        self.root.contains(id)
    }

    /// 树的顺序（叶子从左到右、从上到下）
    pub fn panes(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        self.root.leaves(&mut out);
        out
    }

    /// 把 target 一分为二，新 pane 在 dir 那一边，各占一半，焦点移到新 pane，并退出放大。
    /// 分完以后这两个 pane 有一个小于 min，或者嵌套超过 [`MAX_DEPTH`] 层时什么都不改，返回 false
    pub fn split(&mut self, target: PaneId, dir: SplitDir, new: PaneId, p: &LayoutParams) -> bool {
        if self.contains(new) {
            return false;
        }
        // 分完以后这两个 pane 在第 path.len() + 1 层
        match self.root.path_to(target) {
            Some(path) if path.len() < MAX_DEPTH => {}
            _ => return false,
        }
        let before = self.root.clone();
        let Some(node) = find_leaf(&mut self.root, target) else {
            return false;
        };
        let (old, fresh) = (Box::new(Node::Leaf(target)), Box::new(Node::Leaf(new)));
        let (a, b) = if dir.new_first() {
            (fresh, old)
        } else {
            (old, fresh)
        };
        *node = Node::Split {
            axis: dir.axis(),
            ratio: 0.5,
            a,
            b,
        };
        let m = Metrics::new(p);
        let mut layout = Layout::default();
        self.root
            .layout(m.area, DividerId::ROOT, &m, p.scale, &mut layout);
        let fits = [target, new].iter().all(|id| {
            layout.rect_of(*id).is_some_and(|r| {
                (r.w * p.scale).round() >= m.min.0 && (r.h * p.scale).round() >= m.min.1
            })
        });
        if !fits {
            self.root = before;
            return false;
        }
        self.focused = new;
        self.zoomed = false;
        true
    }

    /// 关掉一个 pane，兄弟占满它的位置，并退出放大。关掉的是焦点 pane 时，焦点给兄弟子树里
    /// 离它最近的叶子（它在 a 时给兄弟的第一个叶子，在 b 时给最后一个）
    pub fn close(&mut self, id: PaneId) -> CloseOutcome {
        let Some(path) = self.root.path_to(id) else {
            return CloseOutcome::NotFound;
        };
        let Some(&(parent, in_b)) = path.last() else {
            return CloseOutcome::Last;
        };
        let node = self.node_mut(parent).expect("路径上的 split 一定在树里");
        let Node::Split { a, b, .. } = std::mem::replace(node, Node::Leaf(id)) else {
            unreachable!("路径的最后一步是 split")
        };
        let sibling = if in_b { *a } else { *b };
        let nearest = if in_b {
            sibling.last_leaf()
        } else {
            sibling.first_leaf()
        };
        *node = sibling;
        if self.focused == id {
            self.focused = nearest;
        }
        self.zoomed = false;
        CloseOutcome::Closed(self.focused)
    }

    /// 把 `other` 整棵树分进 `target` 的 `dir` 那一边（tab 拖进 pane，sotty.h 的
    /// sotty_window_drop_perform）：两边各占一半，`other` 里的比例照旧（有 pane 小于 min 时先往回夹，
    /// 同 [`Node::fit`]），焦点给 `other` 原来的焦点 pane，退出放大。分完以后有 pane 小于 min、
    /// 嵌套超过 [`MAX_DEPTH`] 层，`target` 不在树里，或者 `other` 里有 pane 已经在这棵树里时什么都
    /// 不改，把 `other` 交回来
    pub fn graft(
        &mut self,
        target: PaneId,
        dir: SplitDir,
        other: PaneTree,
        p: &LayoutParams,
    ) -> Result<(), PaneTree> {
        if other.panes().iter().any(|id| self.contains(*id)) {
            return Err(other);
        }
        match self.root.path_to(target) {
            Some(path) if path.len() + 1 + other.root.depth() <= MAX_DEPTH => {}
            _ => return Err(other),
        }
        let m = Metrics::new(p);
        let mut layout = Layout::default();
        self.root
            .layout(m.area, DividerId::ROOT, &m, p.scale, &mut layout);
        let Some(r) = layout.rect_of(target) else {
            return Err(other);
        };
        // 布局是从整像素换算来的，乘回去就是原来的像素
        let s = p.scale;
        let px = Px {
            x: (r.x * s).round(),
            y: (r.y * s).round(),
            w: (r.w * s).round(),
            h: (r.h * s).round(),
        };
        let before = self.root.clone();
        let Some(node) = find_leaf(&mut self.root, target) else {
            return Err(other);
        };
        let (old, new) = (Box::new(Node::Leaf(target)), Box::new(other.root.clone()));
        let (a, b) = if dir.new_first() {
            (new, old)
        } else {
            (old, new)
        };
        *node = Node::Split {
            axis: dir.axis(),
            ratio: 0.5,
            a,
            b,
        };
        node.fit(px, &m);
        let mut layout = Layout::default();
        self.root
            .layout(m.area, DividerId::ROOT, &m, p.scale, &mut layout);
        let fits = other.panes().iter().chain([&target]).all(|id| {
            layout.rect_of(*id).is_some_and(|r| {
                (r.w * p.scale).round() >= m.min.0 && (r.h * p.scale).round() >= m.min.1
            })
        });
        if !fits {
            self.root = before;
            return Err(other);
        }
        self.focused = other.focused;
        self.zoomed = false;
        Ok(())
    }

    /// 两个 pane 换位置（同一个 tab 里拖到另一个 pane 的中间区）：各自占对方原来的地方，大小
    /// 不变；焦点还在原来那个 pane 上（跟着它换了位置），退出放大。是同一个、或者有一个不在树里
    /// 时返回 false
    pub fn swap(&mut self, a: PaneId, b: PaneId) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        self.root.swap(a, b);
        self.zoomed = false;
        true
    }

    /// 把 `pane` 从原位拿下来（兄弟占满原位，同 [`close`](Self::close)），再分进 `target` 的 `dir`
    /// 那一边（[`split`](Self::split)），焦点给它，退出放大（同一个 tab 里拖 pane 到另一个 pane
    /// 的边上）。放不下、`pane` 就是 `target`、有一个不在树里时什么都不改，返回 false
    pub fn move_to(
        &mut self,
        pane: PaneId,
        target: PaneId,
        dir: SplitDir,
        p: &LayoutParams,
    ) -> bool {
        if pane == target || !self.contains(pane) || !self.contains(target) {
            return false;
        }
        let before = self.clone();
        if !matches!(self.close(pane), CloseOutcome::Closed(_)) || !self.split(target, dir, pane, p)
        {
            *self = before;
            return false;
        }
        true
    }

    /// 切换焦点。焦点真的变了才退出放大（点放大中的 pane 不会退出）。id 不在树里时返回 false
    pub fn focus(&mut self, id: PaneId) -> bool {
        if !self.contains(id) {
            return false;
        }
        if id != self.focused {
            self.focused = id;
            self.zoomed = false;
        }
        true
    }

    /// ⌘[ ⌘]：delta 为 1 是下一个，-1 是上一个，首尾相接
    pub fn focus_cycle(&mut self, delta: isize) {
        let panes = self.panes();
        let at = panes.iter().position(|p| *p == self.focused).unwrap_or(0) as isize;
        let next = panes[(at + delta).rem_euclid(panes.len() as isize) as usize];
        self.focus(next);
    }

    /// ⌘⌥方向键：按几何位置找 dir 那一边相邻的 pane（放大时按没放大的布局找）。
    /// 只看在另一个方向上和当前 pane 重叠的 pane（两排竖线错开时，斜对角那个间隔可能更小，
    /// 但不重叠，不能选）。先比间隔，近的优先；再比重叠的长度，长的优先。没有就返回 false
    ///
    /// 不先比重叠：重叠的 pane 里贴着当前 pane 的间隔都正好是一条分隔线宽，更远的那些被贴着的挡住了，
    /// 先比重叠会越过近的选到远的
    pub fn focus_dir(&mut self, dir: Direction, p: &LayoutParams) -> bool {
        let mut layout = Layout::default();
        self.layout_all(p, &mut layout);
        let Some(cur) = layout.rect_of(self.focused) else {
            return false;
        };
        let span = |r: Rect, axis: Axis| match axis {
            Axis::LeftRight => (r.x, r.x + r.w),
            Axis::TopBottom => (r.y, r.y + r.h),
        };
        let along = dir.axis();
        let across = match along {
            Axis::LeftRight => Axis::TopBottom,
            Axis::TopBottom => Axis::LeftRight,
        };
        let (c0, c1) = span(cur, along);
        let (x0, x1) = span(cur, across);
        let best = layout
            .panes
            .iter()
            .filter(|(id, _)| *id != self.focused)
            .filter_map(|&(id, r)| {
                let (r0, r1) = span(r, along);
                let gap = if dir.forward() { r0 - c1 } else { c0 - r1 };
                let (y0, y1) = span(r, across);
                let overlap = y1.min(x1) - y0.max(x0);
                (gap >= -0.01 && overlap > 0.0).then_some((id, gap, overlap))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then(b.2.total_cmp(&a.2)));
        match best {
            Some((id, _, _)) => self.focus(id),
            None => false,
        }
    }

    /// ⌘⌃方向键：先退出放大（不在用户看不到的时候改布局），再把焦点 pane 在 dir 那一边最近的、
    /// 方向对得上的分隔线往 dir 挪 step（逻辑像素，一格）。挪了会让某个 pane 小于 min 时只挪到
    /// 刚好不小于 min。返回布局变没变：退出了放大或者挪了线；没放大、又一点都挪不动或者没有
    /// 这样的分隔线时返回 false
    pub fn nudge(&mut self, dir: Direction, step: f32, p: &LayoutParams) -> bool {
        let unzoomed = std::mem::take(&mut self.zoomed);
        let moved = self.nudge_divider(dir, step, p);
        moved || unzoomed
    }

    fn nudge_divider(&mut self, dir: Direction, step: f32, p: &LayoutParams) -> bool {
        let Some(path) = self.root.path_to(self.focused) else {
            return false;
        };
        // 分隔线在 dir 那一边：往右、往下时焦点在 a 里，往左、往上时在 b 里
        let m = Metrics::new(p);
        let Some(&(id, _)) = path.iter().rev().find(|&&(id, in_b)| {
            in_b != dir.forward()
                && self
                    .split_rect(id, &m)
                    .is_some_and(|(axis, _)| axis == dir.axis())
        }) else {
            return false;
        };
        let delta = if dir.forward() { step } else { -step } * p.scale;
        self.move_divider(id, |a_px| a_px + delta, p)
    }

    /// 拖分隔线：pos 是鼠标沿分隔线法线方向的位置（逻辑像素），分隔线的中心跟着它走，
    /// 同样受 min 限制。返回分隔线挪没挪
    pub fn drag(&mut self, divider: DividerId, pos: f32, p: &LayoutParams) -> bool {
        let m = Metrics::new(p);
        let Some((axis, rect)) = self.split_rect(divider, &m) else {
            return false;
        };
        let target = (pos * p.scale - rect.start(axis) - m.div / 2.0).round();
        self.move_divider(divider, |_| target, p)
    }

    /// 把 split 的 a 改成 `f(现在 a 的长度)`（物理像素），夹在两边的最小长度之间。变了返回 true
    fn move_divider(
        &mut self,
        id: DividerId,
        f: impl FnOnce(f32) -> f32,
        p: &LayoutParams,
    ) -> bool {
        let m = Metrics::new(p);
        let Some((axis, rect)) = self.split_rect(id, &m) else {
            return false;
        };
        let Some(node) = self.node_mut(id) else {
            return false;
        };
        let Node::Split { ratio, a, b, .. } = node else {
            return false;
        };
        let avail = (rect.len(axis) - m.div).max(0.0);
        let (lo, hi) = (a.min_len(axis, &m), avail - b.min_len(axis, &m));
        if avail <= 0.0 || lo > hi {
            return false;
        }
        let now = a_len(rect, axis, *ratio, m.div);
        let want = f(now).clamp(lo, hi).round();
        if want == now {
            return false;
        }
        *ratio = want / avail;
        // 被压小的那边，里面同方向的 split 要重新分，免得某个 pane 小于 min
        node.fit(rect, &m);
        true
    }

    /// 编号为 id 的 split 的方向和它占的矩形（物理像素）
    fn split_rect(&self, id: DividerId, m: &Metrics) -> Option<(Axis, Px)> {
        let (mut node, mut rect) = (&self.root, m.area);
        for k in 0..id.depth {
            let Node::Split { axis, ratio, a, b } = node else {
                return None;
            };
            let (ra, _, rb) = rect.cut(*axis, a_len(rect, *axis, *ratio, m.div), m.div);
            (node, rect) = if id.step(k) { (&**b, rb) } else { (&**a, ra) };
        }
        match node {
            Node::Split { axis, .. } => Some((*axis, rect)),
            Node::Leaf(_) => None,
        }
    }

    fn node_mut(&mut self, id: DividerId) -> Option<&mut Node> {
        let mut node = &mut self.root;
        for k in 0..id.depth {
            let Node::Split { a, b, .. } = node else {
                return None;
            };
            node = if id.step(k) { b.as_mut() } else { a.as_mut() };
        }
        Some(node)
    }

    /// ⌘⌃=：先退出放大，再把整棵树等分（同方向嵌套的 split 按 pane 个数分）。等分会让某个
    /// pane 小于 min 时（另一个方向的子树里排了好几个），那里按 min 来，不严格等分
    pub fn equalize(&mut self, p: &LayoutParams) {
        self.zoomed = false;
        let m = Metrics::new(p);
        self.root.equalize(m.area, &m, true);
        // 注水已经照顾了最小长度，这一遍只补取整差出来的 1 px
        self.fit(p);
    }

    /// 双击分隔线：只等分这个 split 和它下面同方向的子树，同样不突破 min。也退出放大（放大时
    /// 看不到分隔线，只是和 [`PaneTree::equalize`] 保持一致）
    pub fn equalize_at(&mut self, divider: DividerId, p: &LayoutParams) {
        self.zoomed = false;
        let m = Metrics::new(p);
        let Some((_, rect)) = self.split_rect(divider, &m) else {
            return;
        };
        if let Some(node) = self.node_mut(divider) {
            node.equalize(rect, &m, false);
            self.fit(p);
        }
    }

    /// 整棵树按 min 重新夹一遍
    fn fit(&mut self, p: &LayoutParams) {
        let m = Metrics::new(p);
        self.root.fit(m.area, &m);
    }

    /// ⌘⇧↩：放大焦点 pane，或者还原。只有一个 pane 时不做任何事
    pub fn toggle_zoom(&mut self) {
        self.zoomed = !self.zoomed && self.len() > 1;
    }

    pub fn zoomed(&self) -> bool {
        self.zoomed
    }

    /// 算布局。放大时只有焦点 pane、占满 area，没有分隔线
    pub fn layout(&self, p: &LayoutParams, out: &mut Layout) {
        if self.zoomed {
            out.panes.clear();
            out.dividers.clear();
            let m = Metrics::new(p);
            out.panes.push((self.focused, m.area.logical(p.scale)));
        } else {
            self.layout_all(p, out);
        }
    }

    /// 不管放大，算所有 pane 的布局（远程目录给出 tab 的分屏结构）。
    pub(crate) fn layout_all(&self, p: &LayoutParams, out: &mut Layout) {
        out.panes.clear();
        out.dividers.clear();
        let m = Metrics::new(p);
        self.root.layout(m.area, DividerId::ROOT, &m, p.scale, out);
    }
}

fn find_leaf(node: &mut Node, id: PaneId) -> Option<&mut Node> {
    if matches!(node, Node::Leaf(p) if *p == id) {
        return Some(node);
    }
    match node {
        Node::Leaf(_) => None,
        Node::Split { a, b, .. } if a.contains(id) => find_leaf(a, id),
        Node::Split { b, .. } => find_leaf(b, id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 平铺再还原：焦点不在树里时给第一个 pane；只有一个 pane 时不放大；还原不成树、pane 重复
    /// 时是 None。
    #[test]
    fn flat_trees_restore_with_fallbacks() {
        let mut ids = PaneIds::default();
        let (a, b, stranger) = (ids.alloc(), ids.alloc(), ids.alloc());
        let split = Flat::Split {
            axis: Axis::TopBottom,
            ratio: 0.3,
        };
        let items = [split.clone(), Flat::Leaf(a), Flat::Leaf(b)];
        let tree = PaneTree::from_flat(&items, Some(b), true).unwrap();
        assert_eq!(tree.flatten(), items);
        assert_eq!((tree.focused(), tree.zoomed()), (b, true));
        assert_eq!(
            PaneTree::from_flat(&items, Some(stranger), false)
                .unwrap()
                .focused(),
            a
        );
        let single = PaneTree::from_flat(&[Flat::Leaf(a)], Some(a), true).unwrap();
        assert!(!single.zoomed());
        assert_eq!(
            PaneTree::from_flat(&[split.clone(), Flat::Leaf(a), Flat::Leaf(a)], None, false),
            None
        );
        assert_eq!(
            PaneTree::from_flat(&[split, Flat::Leaf(a)], None, false),
            None
        );
    }

    /// 800x600 点、2x、分隔线 1 pt、最小 90x60 点
    fn params() -> LayoutParams {
        LayoutParams {
            area: Rect::new(0.0, 0.0, 800.0, 600.0),
            scale: 2.0,
            divider: 1.0,
            min: (90.0, 60.0),
        }
    }

    fn layout(t: &PaneTree, p: &LayoutParams) -> Layout {
        let mut out = Layout::default();
        t.layout(p, &mut out);
        out
    }

    fn rect(t: &PaneTree, p: &LayoutParams, id: PaneId) -> Rect {
        layout(t, p).rect_of(id).unwrap()
    }

    /// 2x2：A 左上、B 右上、C 左下、D 右下
    fn grid(ids: &mut PaneIds, p: &LayoutParams) -> (PaneTree, [PaneId; 4]) {
        let [a, b, c, d] = [ids.alloc(), ids.alloc(), ids.alloc(), ids.alloc()];
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, p));
        assert!(t.split(a, SplitDir::Down, c, p));
        assert!(t.split(b, SplitDir::Down, d, p));
        (t, [a, b, c, d])
    }

    #[test]
    fn one_pane_fills_the_area() {
        let p = params();
        let t = PaneTree::new(PaneIds::default().alloc());
        let l = layout(&t, &p);
        assert_eq!(l.panes, vec![(t.focused(), p.area)]);
        assert!(l.dividers.is_empty());
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn split_right_puts_the_new_pane_on_the_right_and_focuses_it() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        assert_eq!(t.focused(), b);
        let l = layout(&t, &p);
        // 1600 px 扣掉 2 px 分隔线，两边各 799 px
        assert_eq!(
            l.panes,
            vec![
                (a, Rect::new(0.0, 0.0, 399.5, 600.0)),
                (b, Rect::new(400.5, 0.0, 399.5, 600.0)),
            ]
        );
        assert_eq!(l.dividers.len(), 1);
        assert_eq!(l.dividers[0].axis, Axis::LeftRight);
        assert_eq!(l.dividers[0].rect, Rect::new(399.5, 0.0, 1.0, 600.0));
        assert_eq!(l.dividers[0].hit, Rect::new(396.5, 0.0, 7.0, 600.0));
    }

    #[test]
    fn split_left_and_up_put_the_new_pane_first() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b, c) = (ids.alloc(), ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Left, b, &p));
        assert!(t.split(a, SplitDir::Up, c, &p));
        assert_eq!(t.panes(), vec![b, c, a]);
        assert!(rect(&t, &p, c).y < rect(&t, &p, a).y);
    }

    #[test]
    fn split_that_would_be_too_small_changes_nothing() {
        let p = LayoutParams {
            area: Rect::new(0.0, 0.0, 170.0, 100.0),
            ..params()
        };
        let mut ids = PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(a);
        let before = t.clone();
        // 两边各 84.5 点，小于 90
        assert!(!t.split(a, SplitDir::Right, b, &p));
        // 上下各 49.5 点，小于 60
        assert!(!t.split(a, SplitDir::Down, b, &p));
        assert_eq!(t, before);
        // 刚好放得下：(181 - 1) / 2 = 90
        let p = LayoutParams {
            area: Rect::new(0.0, 0.0, 181.0, 100.0),
            ..p
        };
        assert!(t.split(a, SplitDir::Right, b, &p));
    }

    #[test]
    fn split_rejects_unknown_target_and_duplicate_id() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b, c) = (ids.alloc(), ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(a);
        assert!(!t.split(c, SplitDir::Right, b, &p));
        assert!(!t.split(a, SplitDir::Right, a, &p));
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn closing_gives_focus_to_the_nearest_leaf_of_the_sibling() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, c, d]) = grid(&mut ids, &p);
        assert_eq!(t.panes(), vec![a, c, b, d]);
        // A 在 a 一边：焦点给兄弟（C）的第一个叶子
        t.focus(a);
        assert_eq!(t.close(a), CloseOutcome::Closed(c));
        assert_eq!(rect(&t, &p, c), Rect::new(0.0, 0.0, 399.5, 600.0));
        // 右边一列整个是 B / D；关 B（在 a 一边）→ D
        t.focus(b);
        assert_eq!(t.close(b), CloseOutcome::Closed(d));
        // 关 D（在 b 一边，兄弟是 C）→ C 的最后一个叶子
        assert_eq!(t.close(d), CloseOutcome::Closed(c));
        assert_eq!(layout(&t, &p).panes, vec![(c, p.area)]);
        // 最后一个：树不变，由调用方关 tab
        assert_eq!(t.close(c), CloseOutcome::Last);
        assert_eq!(t.panes(), vec![c]);
        // 已经关过的 id 不是"最后一个"，不能让调用方关 tab
        assert_eq!(t.close(d), CloseOutcome::NotFound);
        assert_eq!(t.panes(), vec![c]);
    }

    #[test]
    fn closing_another_pane_keeps_focus() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, c, d]) = grid(&mut ids, &p);
        t.focus(d);
        assert_eq!(t.close(a), CloseOutcome::Closed(d));
        assert_eq!(t.close(b), CloseOutcome::Closed(d));
        assert_eq!(t.panes(), vec![c, d]);
        assert_eq!(t.close(PaneId(99)), CloseOutcome::NotFound);
        assert_eq!(t.panes(), vec![c, d]);
    }

    #[test]
    fn closing_the_last_b_pane_takes_the_last_leaf_of_its_sibling() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b, c) = (ids.alloc(), ids.alloc(), ids.alloc());
        // (A / B) | C
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, c, &p));
        assert!(t.split(a, SplitDir::Down, b, &p));
        t.focus(c);
        assert_eq!(t.close(c), CloseOutcome::Closed(b));
    }

    #[test]
    fn focus_cycle_follows_tree_order_and_wraps() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, c, d]) = grid(&mut ids, &p);
        t.focus(a);
        let mut seen = Vec::new();
        for _ in 0..4 {
            t.focus_cycle(1);
            seen.push(t.focused());
        }
        assert_eq!(seen, vec![c, b, d, a]);
        t.focus_cycle(-1);
        assert_eq!(t.focused(), d);
    }

    #[test]
    fn focus_dir_moves_to_the_adjacent_pane() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, c, d]) = grid(&mut ids, &p);
        t.focus(a);
        assert!(t.focus_dir(Direction::Right, &p));
        assert_eq!(t.focused(), b);
        assert!(t.focus_dir(Direction::Down, &p));
        assert_eq!(t.focused(), d);
        assert!(t.focus_dir(Direction::Left, &p));
        assert_eq!(t.focused(), c);
        assert!(!t.focus_dir(Direction::Left, &p));
        assert!(!t.focus_dir(Direction::Down, &p));
        assert_eq!(t.focused(), c);
    }

    #[test]
    fn focus_dir_prefers_the_closest_then_the_most_overlap() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b, c, d) = (ids.alloc(), ids.alloc(), ids.alloc(), ids.alloc());
        // A | (B / C)，C 再分成 C | D：从 A 往右，B 和 C 都贴着 A，D 远一些
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        assert!(t.split(b, SplitDir::Down, c, &p));
        assert!(t.split(c, SplitDir::Right, d, &p));
        // B 往下的分隔线挪到 1/4 处：C 和 A 的重叠更长
        let l = layout(&t, &p);
        let tb = l
            .dividers
            .iter()
            .find(|x| x.axis == Axis::TopBottom)
            .unwrap();
        t.drag(tb.id, 150.0, &p);
        t.focus(a);
        assert!(t.focus_dir(Direction::Right, &p));
        assert_eq!(t.focused(), c);
    }

    #[test]
    fn focus_dir_skips_a_diagonal_pane_that_does_not_overlap() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b, c, d) = (ids.alloc(), ids.alloc(), ids.alloc(), ids.alloc());
        // 上排 A | B，下排 C | D，下排的竖线比上排左移 2 物理像素：
        // D 的左边正好在 A 的右边（间隔 0），B 隔一条线（间隔 1 点），但 D 和 A 上下不重叠
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Down, c, &p));
        assert!(t.split(a, SplitDir::Right, b, &p));
        assert!(t.split(c, SplitDir::Right, d, &p));
        let l = layout(&t, &p);
        let cd = l
            .dividers
            .iter()
            .find(|x| x.axis == Axis::LeftRight && x.rect.y > 300.0)
            .unwrap()
            .id;
        t.drag(cd, 399.0, &p);
        let l = layout(&t, &p);
        let (ra, rd) = (l.rect_of(a).unwrap(), l.rect_of(d).unwrap());
        assert_eq!(rd.x, ra.x + ra.w, "场景没搭对: {l:?}");
        t.focus(a);
        assert!(t.focus_dir(Direction::Right, &p));
        assert_eq!(t.focused(), b);
    }

    #[test]
    fn nudge_moves_the_divider_on_that_side_by_one_step() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        t.focus(a);
        assert!(t.nudge(Direction::Right, 8.0, &p));
        assert_eq!(rect(&t, &p, a).w, 407.5);
        // A 左边没有分隔线，也没有上下排的分隔线
        assert!(!t.nudge(Direction::Left, 8.0, &p));
        assert!(!t.nudge(Direction::Down, 8.0, &p));
        // B 的左边是那条分隔线：往左挪，B 变宽
        t.focus(b);
        assert!(t.nudge(Direction::Left, 8.0, &p));
        assert_eq!(rect(&t, &p, b).w, 399.5);
        assert!(!t.nudge(Direction::Right, 8.0, &p));
    }

    #[test]
    fn nudge_picks_the_nearest_matching_divider() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, _, _]) = grid(&mut ids, &p);
        let _ = b;
        // A 在 A / C 里，再往上是 (A / C) | (B / D)：往右只能挪中间那条竖线
        t.focus(a);
        assert!(t.nudge(Direction::Right, 8.0, &p));
        assert_eq!(rect(&t, &p, a).w, 407.5);
        // 往下挪的是 A / C 之间的横线，只影响左边一列
        assert!(t.nudge(Direction::Down, 8.0, &p));
        assert_eq!(rect(&t, &p, a).h, 307.5);
        assert_eq!(rect(&t, &p, b).h, 299.5);
    }

    #[test]
    fn nudge_and_drag_stop_at_the_minimum_size() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        t.focus(a);
        // 有上限：挪不动时 nudge 必须返回 false，否则这里会一直挪下去
        let moved = (0..100)
            .take_while(|_| t.nudge(Direction::Right, 50.0, &p))
            .count();
        assert!(moved < 100, "到了最小尺寸还在挪");
        assert_eq!(rect(&t, &p, b).w, 90.0);
        let d = layout(&t, &p).dividers[0].id;
        t.drag(d, 0.0, &p);
        assert_eq!(rect(&t, &p, a).w, 90.0);
        assert!(t.drag(d, 300.0, &p));
        // 分隔线的中心跟着鼠标：a 宽 299.5，线在 299.5–300.5
        assert_eq!(rect(&t, &p, a).w, 299.5);
        assert!(!t.drag(d, 300.0, &p), "already there");
        assert!(t.drag(d, 0.0, &p));
        assert!(!t.drag(d, -50.0, &p), "pinned at the minimum");
    }

    #[test]
    fn equalize_splits_same_axis_chains_by_pane_count() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b, c) = (ids.alloc(), ids.alloc(), ids.alloc());
        // A | (B | C)：第二刀分的是 B，A 仍占一半
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        assert!(t.split(b, SplitDir::Right, c, &p));
        assert_eq!(rect(&t, &p, a).w, 399.5);
        t.equalize(&p);
        let widths: Vec<f32> = layout(&t, &p).panes.iter().map(|(_, r)| r.w).collect();
        // 1600 px 扣掉两条 2 px 的线，每个约 532 px
        for w in &widths {
            assert!((w - 266.0).abs() <= 0.5, "{widths:?}");
        }
    }

    #[test]
    fn equalize_keeps_nested_panes_above_the_minimum() {
        let p = params();
        let mut ids = PaneIds::default();
        let [a, b, c, d, e, f, g] = std::array::from_fn(|_| ids.alloc());
        // A | B | (C / (D | F | E | G))：按 pane 个数等分时右边一列只有 1/3，放不下下面四个。
        // 在宽一倍的窗口里分出来（每次分都要放得下），再在 800 点宽时等分
        let wide = LayoutParams {
            area: Rect::new(0.0, 0.0, 1600.0, 600.0),
            ..p
        };
        let build = || {
            let mut t = PaneTree::new(a);
            assert!(t.split(a, SplitDir::Right, b, &wide));
            assert!(t.split(b, SplitDir::Right, c, &wide));
            assert!(t.split(c, SplitDir::Down, d, &wide));
            assert!(t.split(d, SplitDir::Right, e, &wide));
            assert!(t.split(d, SplitDir::Right, f, &wide));
            assert!(t.split(e, SplitDir::Right, g, &wide));
            t
        };
        let check = |t: &PaneTree, what: &str| {
            let l = layout(t, &p);
            for (id, r) in &l.panes {
                assert!(r.w >= 90.0 && r.h >= 60.0, "{what}: {id:?} {r:?}");
            }
            // 右边一列刚好放下四个：4 × 90 + 3 条线
            assert_eq!(l.rect_of(c).unwrap().w, 363.0, "{what}");
        };
        let mut t = build();
        t.equalize(&p);
        check(&t, "equalize");
        // 缺口由 A、B 平摊：(1600 − 2 × 2 − 726) / 2 = 435 px
        let l = layout(&t, &p);
        assert_eq!(l.rect_of(a).unwrap().w, 217.5);
        assert_eq!(l.rect_of(b).unwrap().w, 217.5);
        let mut t = build();
        let root = layout(&t, &p).dividers[0].id;
        t.equalize_at(root, &p);
        check(&t, "equalize_at");
    }

    #[test]
    fn equalize_shares_the_shortfall_regardless_of_position() {
        let p = params();
        // 按最小尺寸 0 分出来，再按最小 90 点等分
        let loose = LayoutParams {
            min: (0.0, 0.0),
            ..p
        };
        for x_first in [false, true] {
            let mut ids = PaneIds::default();
            let [a, b, c, e, x, d1, d2, d3, d4] = std::array::from_fn(|_| ids.alloc());
            // 根上一排 5 个，X 在最左或最右；X 再分成上 1 下 4，至少要 4 × 90 + 3 条线 = 363 点
            let row = if x_first {
                [x, a, b, c, e]
            } else {
                [a, b, c, e, x]
            };
            let mut t = PaneTree::new(row[0]);
            for w in row.windows(2) {
                assert!(t.split(w[0], SplitDir::Right, w[1], &loose));
            }
            assert!(t.split(x, SplitDir::Down, d1, &loose));
            for (from, to) in [(d1, d2), (d2, d3), (d3, d4)] {
                assert!(t.split(from, SplitDir::Right, to, &loose));
            }
            t.equalize(&p);
            let l = layout(&t, &p);
            let w = |id| l.rect_of(id).unwrap().w;
            // 其余 4 个平分剩下的：(1600 − 4 × 2 − 726) / 4 = 216.5 px，取整到像素
            for id in [a, b, c, e] {
                assert!((w(id) - 108.25).abs() <= 0.25, "x_first {x_first}: {l:?}");
            }
            assert!((363.0..=363.5).contains(&w(x)), "x_first {x_first}: {l:?}");
            for id in [d1, d2, d3, d4] {
                assert!(w(id) >= 90.0, "x_first {x_first}: {l:?}");
            }
        }
    }

    #[test]
    fn equalize_never_leaves_a_pane_below_the_minimum() {
        // 份额不是整像素时，各层分别取整，可能让放在最小长度的成员差 1 px；扫一遍窗口宽度和 scale。
        // 至少要 4 × 90 + 363 + 4 条线 = 727 点，从 730 点起
        let loose = LayoutParams {
            min: (0.0, 0.0),
            ..params()
        };
        let mut ids = PaneIds::default();
        let [a, b, c, e, x, d1, d2, d3, d4] = std::array::from_fn(|_| ids.alloc());
        let mut t = PaneTree::new(a);
        for w in [a, b, c, x, e].windows(2) {
            assert!(t.split(w[0], SplitDir::Right, w[1], &loose));
        }
        assert!(t.split(x, SplitDir::Down, d1, &loose));
        for (from, to) in [(d1, d2), (d2, d3), (d3, d4)] {
            assert!(t.split(from, SplitDir::Right, to, &loose));
        }
        for scale in [1.0, 1.5, 1.75, 2.0] {
            for i in 0..400 {
                let p = LayoutParams {
                    area: Rect::new(0.0, 0.0, 730.0 + i as f32 * 0.37, 600.0),
                    scale,
                    min: (90.0, 60.0),
                    ..params()
                };
                let mut t = t.clone();
                t.equalize(&p);
                let m = Metrics::new(&p);
                for (id, r) in layout(&t, &p).panes {
                    assert!(
                        (r.w * scale).round() >= m.min.0,
                        "scale {scale}, width {}: {id:?} {r:?}",
                        p.area.w
                    );
                }
            }
        }
    }

    #[test]
    fn equalize_at_leaves_other_axis_subtrees_alone() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b, c, d) = (ids.alloc(), ids.alloc(), ids.alloc(), ids.alloc());
        // A | (B / (C | D))
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        assert!(t.split(b, SplitDir::Down, c, &p));
        assert!(t.split(c, SplitDir::Right, d, &p));
        let ids_of = |t: &PaneTree| {
            let l = layout(t, &p);
            (l.dividers[0].id, l.dividers[1].id, l.dividers[2].id)
        };
        let (root, tb, cd) = ids_of(&t);
        t.drag(root, 200.0, &p);
        t.drag(tb, 400.0, &p);
        t.drag(cd, 700.0, &p);
        let before = layout(&t, &p);
        t.equalize_at(root, &p);
        let after = layout(&t, &p);
        assert_eq!(after.panes[0].1.w, 399.5, "根等分了");
        // 下面的横线（不同方向）和它里面的竖线都没动：B、C 的高度不变，C 和 D 的比例不变
        assert_eq!(before.panes[1].1.h, after.panes[1].1.h);
        assert_eq!(before.panes[2].1.h, after.panes[2].1.h);
        assert!(after.panes[2].1.w > after.panes[3].1.w * 2.0);
        // ⌘⌃= 全部等分。像素数是奇数时两边差 1 个物理像素（C | D 分 797 px）
        t.equalize(&p);
        let l = layout(&t, &p);
        assert_eq!(l.panes[1].1.h, l.panes[2].1.h);
        assert!((l.panes[2].1.w - l.panes[3].1.w).abs() <= 0.5, "{l:?}");
    }

    #[test]
    fn zoom_shows_only_the_focused_pane_until_focus_or_structure_changes() {
        let p = params();
        let mut ids = PaneIds::default();
        let a = ids.alloc();
        let mut t = PaneTree::new(a);
        t.toggle_zoom();
        assert!(!t.zoomed(), "只有一个 pane 时不放大");

        let (mut t, [a, b, c, _]) = grid(&mut ids, &p);
        t.focus(a);
        t.toggle_zoom();
        assert!(t.zoomed());
        let l = layout(&t, &p);
        assert_eq!(l.panes, vec![(a, p.area)]);
        assert!(l.dividers.is_empty());
        // 点放大中的 pane 不退出；换焦点退出
        assert!(t.focus(a));
        assert!(t.zoomed());
        assert!(t.focus(b));
        assert!(!t.zoomed());
        t.toggle_zoom();
        t.toggle_zoom();
        assert!(!t.zoomed(), "再按一次还原");
        // 分屏、关闭、⌘] 都退出
        t.toggle_zoom();
        let e = ids.alloc();
        assert!(t.split(b, SplitDir::Right, e, &p));
        assert!(!t.zoomed());
        t.toggle_zoom();
        t.close(c);
        assert!(!t.zoomed());
        t.toggle_zoom();
        t.focus_cycle(1);
        assert!(!t.zoomed());
    }

    #[test]
    fn nudge_and_equalize_leave_zoom_first() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, _, _]) = grid(&mut ids, &p);
        // 中序：A / C 的横线、根的竖线、B / D 的横线
        let root = layout(&t, &p).dividers[1].id;
        t.focus(a);
        t.toggle_zoom();
        assert!(t.nudge(Direction::Right, 8.0, &p));
        assert!(!t.zoomed());
        assert_eq!(rect(&t, &p, a).w, 407.5, "退出放大后照样挪");
        // 挪不动（A 左边没有竖线），但退出了放大，布局变了
        t.toggle_zoom();
        assert!(t.nudge(Direction::Left, 8.0, &p));
        assert!(!t.zoomed());
        assert!(!t.nudge(Direction::Left, 8.0, &p));
        t.toggle_zoom();
        t.equalize(&p);
        assert!(!t.zoomed());
        assert_eq!(rect(&t, &p, b).w, 399.5);
        t.toggle_zoom();
        t.equalize_at(root, &p);
        assert!(!t.zoomed());
    }

    #[test]
    fn split_stops_at_the_maximum_depth() {
        // 最小尺寸为 0，只受层数限制
        let p = LayoutParams {
            min: (0.0, 0.0),
            ..params()
        };
        let mut ids = PaneIds::default();
        let first = ids.alloc();
        let mut t = PaneTree::new(first);
        for i in 0..MAX_DEPTH {
            let dir = if i % 2 == 0 {
                SplitDir::Right
            } else {
                SplitDir::Down
            };
            assert!(t.split(t.focused(), dir, ids.alloc(), &p), "第 {i} 次");
        }
        let deepest = t.focused();
        assert!(!t.split(deepest, SplitDir::Right, ids.alloc(), &p));
        assert_eq!(t.len(), MAX_DEPTH + 1);
        // 浅的 pane 照样能分；布局和分隔线编号都正常
        assert!(t.split(first, SplitDir::Down, ids.alloc(), &p));
        let l = layout(&t, &p);
        assert_eq!(l.panes.len(), MAX_DEPTH + 2);
        let mut seen: Vec<_> = l.dividers.iter().map(|d| d.id).collect();
        seen.dedup();
        assert_eq!(seen.len(), MAX_DEPTH + 1);
    }

    #[test]
    fn min_size_survives_the_round_trip_through_scale() {
        // app 按物理像素算好最小尺寸再除以 scale，乘回去不能因为浮点误差多出 1 px
        for n in 100..400 {
            let p = LayoutParams {
                scale: 1.75,
                min: (n as f32 / 1.75, n as f32 / 1.75),
                ..params()
            };
            assert_eq!(Metrics::new(&p).min, (n as f32, n as f32), "n = {n}");
        }
    }

    #[test]
    fn focus_dir_while_zoomed_uses_the_full_layout() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, _, _]) = grid(&mut ids, &p);
        t.focus(a);
        t.toggle_zoom();
        assert!(t.focus_dir(Direction::Right, &p));
        assert_eq!(t.focused(), b);
        assert!(!t.zoomed());
    }

    #[test]
    fn layout_lands_on_whole_physical_pixels() {
        for scale in [1.0, 1.5, 2.0] {
            let p = LayoutParams {
                area: Rect::new(3.3, 20.0, 801.7, 577.3),
                scale,
                ..params()
            };
            let mut ids = PaneIds::default();
            let (mut t, _) = grid(&mut ids, &p);
            let e = ids.alloc();
            assert!(t.split(t.focused(), SplitDir::Right, e, &p));
            let l = layout(&t, &p);
            let rects = l
                .panes
                .iter()
                .map(|(_, r)| *r)
                .chain(l.dividers.iter().map(|d| d.rect));
            for r in rects {
                for v in [r.x, r.y, r.w, r.h] {
                    let px = v * scale;
                    assert!((px - px.round()).abs() < 1e-3, "scale {scale}: {r:?}");
                }
            }
            // 加起来正好铺满：最右一列的右边和 area 的右边对齐（取整后）
            let right = l
                .panes
                .iter()
                .map(|(_, r)| ((r.x + r.w) * scale).round())
                .fold(0.0, f32::max);
            assert_eq!(right, ((p.area.x + p.area.w) * scale).round());
        }
    }

    #[test]
    fn hit_testing_panes_and_dividers() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b) = (ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        let l = layout(&t, &p);
        assert_eq!(l.pane_at(100.0, 100.0), Some(a));
        assert_eq!(l.pane_at(500.0, 100.0), Some(b));
        assert_eq!(l.pane_at(400.0, 100.0), None, "分隔线上");
        assert!(l.divider_at(400.0, 100.0).is_some());
        assert!(l.divider_at(397.0, 100.0).is_some(), "拖动范围比线宽");
        assert!(l.divider_at(390.0, 100.0).is_none());
    }

    #[test]
    fn divider_at_prefers_the_deeper_divider_where_they_cross() {
        let p = params();
        let mut ids = PaneIds::default();
        let (t, [a, b, _, _]) = grid(&mut ids, &p);
        let l = layout(&t, &p);
        // 两列各有一条横线，在 y = 300 附近，靠近中间竖线的地方和竖线的拖动范围重叠。
        // 左右两边都要取横线：左边那条在 dividers 里排在根的竖线前面
        for (x, pane) in [(402.0, b), (398.0, a)] {
            let d = l.divider_at(x, 300.0).unwrap();
            assert_eq!(d.axis, Axis::TopBottom, "x = {x}");
            let mut t = t.clone();
            t.drag(d.id, 200.0, &p);
            assert!(rect(&t, &p, pane).h < 200.0, "x = {x}");
        }
        // 只在竖线的拖动范围里
        assert_eq!(l.divider_at(398.0, 100.0).unwrap().axis, Axis::LeftRight);
    }

    #[test]
    fn moving_a_divider_keeps_nested_panes_above_the_minimum() {
        let p = params();
        let mut ids = PaneIds::default();
        let (a, b, c, d) = (ids.alloc(), ids.alloc(), ids.alloc(), ids.alloc());
        // A | (B | C)：先把 C 压到最小，再把根的竖线拖到最右，B 也要停在最小
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        assert!(t.split(b, SplitDir::Right, c, &p));
        let (root, bc) = {
            let l = layout(&t, &p);
            (l.dividers[0].id, l.dividers[1].id)
        };
        t.drag(bc, 800.0, &p);
        t.drag(root, 800.0, &p);
        let widths: Vec<f32> = layout(&t, &p).panes.iter().map(|(_, r)| r.w).collect();
        assert_eq!(widths, vec![618.0, 90.0, 90.0]);
        // 隔着一层另一个方向的 split 也一样：A | (B / (C | D))
        let mut t = PaneTree::new(a);
        assert!(t.split(a, SplitDir::Right, b, &p));
        assert!(t.split(b, SplitDir::Down, c, &p));
        assert!(t.split(c, SplitDir::Right, d, &p));
        let cd = layout(&t, &p).dividers[2].id;
        t.drag(cd, 800.0, &p);
        // nudge 走同一条路
        t.focus(a);
        while t.nudge(Direction::Right, 50.0, &p) {}
        let l = layout(&t, &p);
        assert_eq!(l.rect_of(c).unwrap().w, 90.0, "{l:?}");
        assert_eq!(l.rect_of(d).unwrap().w, 90.0, "{l:?}");
        assert_eq!(l.rect_of(a).unwrap().w, 618.0);
    }

    /// tab 拖进 pane：整棵树分进目标的那一边，各占一半，焦点给挪进来的那棵树原来的焦点 pane，
    /// 退出放大；左、上那一边是挪进来的树在前。
    #[test]
    fn a_tree_grafts_onto_one_side_of_a_pane() {
        let p = params();
        let mut ids = PaneIds::default();
        let (x, y) = (ids.alloc(), ids.alloc());
        let mut t = PaneTree::new(x);
        let (mut other, [a, b, c, d]) = grid(&mut ids, &p);
        other.focus(d);
        t.toggle_zoom();
        assert!(t.graft(x, SplitDir::Left, other.clone(), &p).is_ok());
        assert_eq!(t.panes(), [a, c, b, d, x]);
        assert_eq!(t.focused(), d);
        assert!(!t.zoomed());
        assert_eq!(rect(&t, &p, x).x, 400.5);
        assert!(
            rect(&t, &p, b).x > rect(&t, &p, a).x,
            "the grafted tree keeps its shape"
        );

        let mut t = PaneTree::new(x);
        assert!(t.split(x, SplitDir::Down, y, &p));
        assert!(t.graft(y, SplitDir::Up, other.clone(), &p).is_ok());
        assert_eq!(t.panes(), [x, a, c, b, d, y]);
        // y 只剩 150 pt 高，再往下分一棵 2x2（至少 2×60 + 1）放不下：什么都不改。
        let before = t.clone();
        let back = t.graft(y, SplitDir::Down, other.clone(), &p).unwrap_err();
        assert_eq!(back, other);
        assert_eq!(t, before);
        // 已经在树里的 pane、不在树里的目标：不收。
        assert!(t.graft(x, SplitDir::Right, PaneTree::new(a), &p).is_err());
        assert!(
            t.graft(ids.alloc(), SplitDir::Right, PaneTree::new(ids.alloc()), &p)
                .is_err()
        );
        assert_eq!(t, before);
    }

    /// 挪进来的树里有 pane 被比例压到最小以下时先往回夹：整体放得下就收。
    #[test]
    fn a_grafted_tree_is_fitted_before_checking() {
        let p = params();
        let mut ids = PaneIds::default();
        let (x, a, b) = (ids.alloc(), ids.alloc(), ids.alloc());
        let mut other = PaneTree::new(a);
        assert!(other.split(a, SplitDir::Right, b, &p));
        // 拖到 a 只剩 100 pt 宽；分进 x 的一半（399.5 pt）以后按比例只剩约 50 pt，小于 90。
        let div = layout(&other, &p).dividers[0].id;
        assert!(other.drag(div, 100.0, &p));
        let mut t = PaneTree::new(x);
        assert!(t.graft(x, SplitDir::Right, other, &p).is_ok());
        assert!(rect(&t, &p, a).w >= 90.0, "{:?}", rect(&t, &p, a));
    }

    /// 嫁接超过 MAX_DEPTH 层不收。
    #[test]
    fn a_graft_too_deep_is_refused() {
        // 最小尺寸为 0，只受层数限制（同 split_stops_at_the_maximum_depth）
        let p = LayoutParams {
            min: (0.0, 0.0),
            ..params()
        };
        let mut ids = PaneIds::default();
        let mut deep = PaneTree::new(ids.alloc());
        for i in 0..MAX_DEPTH - 1 {
            let dir = if i % 2 == 0 {
                SplitDir::Right
            } else {
                SplitDir::Down
            };
            assert!(
                deep.split(deep.focused(), dir, ids.alloc(), &p),
                "第 {i} 次"
            );
        }
        let x = ids.alloc();
        let mut t = PaneTree::new(x);
        // deep 有 MAX_DEPTH - 1 层，分进去以后最深的在第 MAX_DEPTH 层：正好收。
        assert!(
            t.clone()
                .graft(x, SplitDir::Right, deep.clone(), &p)
                .is_ok()
        );
        let y = ids.alloc();
        assert!(t.split(x, SplitDir::Right, y, &p));
        assert!(t.graft(x, SplitDir::Right, deep, &p).is_err());
    }

    /// 中间区：两个 pane 换位置，大小不变，焦点跟着原来的 pane。
    #[test]
    fn two_panes_swap_places() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, c, d]) = grid(&mut ids, &p);
        t.focus(a);
        let (ra, rd) = (rect(&t, &p, a), rect(&t, &p, d));
        t.toggle_zoom();
        assert!(t.swap(a, d));
        assert_eq!((rect(&t, &p, a), rect(&t, &p, d)), (rd, ra));
        assert_eq!(t.focused(), a);
        assert!(!t.zoomed());
        assert_eq!(t.panes(), [d, c, b, a]);
        assert!(!t.swap(b, b));
        assert!(!t.swap(b, ids.alloc()));
    }

    /// 边缘区：从原位拿下来，兄弟占满原位，再分进目标的那一边，焦点给它。
    #[test]
    fn a_pane_moves_next_to_another() {
        let p = params();
        let mut ids = PaneIds::default();
        let (mut t, [a, b, c, d]) = grid(&mut ids, &p);
        t.focus(c);
        assert!(t.move_to(a, d, SplitDir::Down, &p));
        assert_eq!(t.panes(), [c, b, d, a]);
        assert_eq!(t.focused(), a);
        assert_eq!(rect(&t, &p, c).h, 600.0, "c fills where a was");
        assert_eq!(rect(&t, &p, d).w, rect(&t, &p, a).w);
        assert!(rect(&t, &p, a).y > rect(&t, &p, d).y);

        // 自己、不在树里的、放不下的：什么都不改。
        let before = t.clone();
        assert!(!t.move_to(a, a, SplitDir::Up, &p));
        assert!(!t.move_to(a, ids.alloc(), SplitDir::Up, &p));
        let mut small = PaneTree::new(ids.alloc());
        assert!(!small.move_to(small.focused(), a, SplitDir::Up, &p));
        let tight = LayoutParams {
            min: (90.0, 150.0),
            ..p
        };
        assert!(!t.move_to(b, a, SplitDir::Up, &tight));
        assert_eq!(t, before);
    }
}
