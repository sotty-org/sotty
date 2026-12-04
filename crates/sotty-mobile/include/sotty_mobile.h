// Sotty 的 iPhone 端核心（crates/sotty-mobile）。全部在主线程上调用。
#pragma once
#include <stdbool.h>
#include <stdint.h>

typedef struct Replica SottyReplica;
typedef struct View SottyView;

// 副本：Mac 发来的快照、输出、改尺寸按位置接上。返回 false 表示接不上（位置不对、还没有快照、
// 快照读不进来），外壳要重新订阅拿新快照。
// 副本的版本（终端内核源码的哈希）：订阅时带上，Mac 的内核不是同一份源码就拒绝。
const char *sotty_replica_version(void);
SottyReplica *sotty_replica_new(void);
void sotty_replica_free(SottyReplica *r);
bool sotty_replica_snapshot(SottyReplica *r, const uint8_t *data, uintptr_t len, uint64_t seq,
                            uint16_t cell_width, uint16_t cell_height);
bool sotty_replica_output(SottyReplica *r, const uint8_t *data, uintptr_t len, uint64_t seq);
bool sotty_replica_resize(SottyReplica *r, uint16_t cols, uint16_t rows, uint16_t cell_width,
                          uint16_t cell_height, uint64_t seq);
// Mac 在位置 seq 的校验值。对不上时副本丢掉自己，返回 false：外壳不带位置重新订阅。
bool sotty_replica_check(SottyReplica *r, uint64_t seq, uint64_t digest);
// 下一帧应该从哪个位置开始，也是回给 Mac 的确认位置。
uint64_t sotty_replica_seq(const SottyReplica *r);
bool sotty_replica_ready(const SottyReplica *r);
// 拖动该交给程序（发 wheel 给 Mac），而不是滚副本的历史。
bool sotty_replica_wants_wheel(const SottyReplica *r);
// 本地滚历史，正数往回看。
void sotty_replica_scroll(SottyReplica *r, int32_t lines);
void sotty_replica_scroll_to_bottom(SottyReplica *r);

// 渲染器，画在 layer（CAMetalLayer）上；尺寸是物理像素。没有 GPU 时返回 NULL。
SottyView *sotty_view_new(void *layer, uint32_t width, uint32_t height, double scale,
                          const char *family, float size_pt);
void sotty_view_free(SottyView *v);
void sotty_view_resize(SottyView *v, uint32_t width, uint32_t height, double scale);
// 手机自己的字号下放得下的格子数和格子的像素（手机打字时 Mac 上的终端改成这个尺寸）。终端比这个大时
// 画的时候缩小字号放下整个网格。
void sotty_view_grid(const SottyView *v, uint16_t *cols, uint16_t *rows, uint16_t *cell_width,
                     uint16_t *cell_height);
void sotty_view_cell_at(const SottyView *v, double x, double y, uint16_t *col, uint16_t *row);
double sotty_view_line_height(const SottyView *v);
// 画面跟着 Core Animation 事务上屏，和同一轮里挪 layer 一起出现。
void sotty_view_set_present_with_transaction(SottyView *v, bool on);
// 下一次 draw 一定画（换了一个副本来画）。
void sotty_view_invalidate(SottyView *v);
// 副本或画布变了就画一帧；画了返回 true。
bool sotty_view_draw(SottyView *v, SottyReplica *r);
// 上一帧的视口（离底部多少行、历史多少行）和背景色 0xRRGGBB。
void sotty_view_status(const SottyView *v, uint32_t *offset, uint32_t *history, uint32_t *background);
// 上一次画的那帧比再前一帧内容往下挪了几行（往回看为正），看不出时 0。
int32_t sotty_view_moved(const SottyView *v);
