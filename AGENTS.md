# Working on Kelp

Kelp 是 AI native 终端：Rust 宿主，渲染用自研 wgpu，内核是自研的 kelp-vt。先做 macOS，之后上 Windows/Linux。选型依据见 `docs/research/decision.html`，交接背景见 `docs/handoff.md`。

## 协作

- 回复和文档都用中文。事实和推断分开标注，没验证过的不写成结论。
- orchestrator 负责分工、接口 crate 和合并。每位开发人员在自己的 worktree 和分支上开发，不要直接改 `main`。
- 跨 crate 的接口改动，要先和 orchestrator 对齐。

## UI conventions（沿用 Keel）

- **No sparkles.** 任何地方都不用 Sparkles 这类"AI 魔法"图标。AI 功能用朴素、能说明用途的图标。
- UI copy is English. Sentence case, no exclamation marks.

## Workflow

- `cargo build` 和 `cargo test` 在 workspace 根目录跑。`experiments/` 已经从 workspace 排除，日常构建不需要 Zig。
- Commit messages: imperative summary line, body explains the why.
