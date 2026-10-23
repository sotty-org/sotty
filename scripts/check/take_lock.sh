# source 进来用：拿共享编译锁，退出时释放。锁是目录，里面写持有者的 pid。
#   . scripts/check/take_lock.sh                    只拿 1 号槽（review-target.lock，用 review-target）
#   KELP_LOCK_ANY=1 . scripts/check/take_lock.sh    1 号或 2 号槽都行；拿到后 $KELP_TARGET 是该槽的 target 目录，必须用它
#   KELP_LOCK_ALL=1 . scripts/check/take_lock.sh    两个槽都拿（计时测量用）：先占 1 号并标 all，新的人不再进 2 号，等 2 号空出来
# 锁和 target 在 ${KELP_REVIEW_ROOT:-$HOME/Library/Caches/kelp-review} 下，不存在就建。
# 两个槽各用各的 target：共用 target 会互相等 cargo 的锁，还要互相 touch。
# 只有 1 号槽被有 pid、没标 all 的人占着时才进 2 号：1 号没有 pid 是老的 mkdir 写法（frame-bench run.sh 的测量），不进。
# "查残留、建目录、写 pid"在 <锁>.acq 的 flock 里做；只清 pid 文件里的进程已经不在的锁，不碰没有 pid 的目录。放锁时只删 pid 是自己的。
# 内部变量都用 _kelp_ 开头，不改调用方的变量（两槽版曾覆盖调用方的 S）；会设上的只有 L、L2、KELP_TARGET。
# 调用方开着 set -u 也要能用：可选变量一律写成 ${X:-}（曾因此没拿锁就跑了 1.5 分钟）。bash 和 zsh 都能 source。
# 不要在有人 source 着它的时候原地改：写新文件再 mv 过来。
_kelp_root=${KELP_REVIEW_ROOT:-$HOME/Library/Caches/kelp-review}
mkdir -p "$_kelp_root"
L=$_kelp_root/review-target.lock
L2=$_kelp_root/review-target-2.lock
KELP_TARGET=$_kelp_root/review-target
_kelp_held1= _kelp_held2=
_kelp_take() {
  (
    python3 -I -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX)' || exit 1
    p=$(cat "$1/pid" 2>/dev/null || true)
    if [ -n "$p" ] && ! kill -0 "$p" 2>/dev/null; then rm -f "$1/pid" "$1/all"; rmdir "$1" 2>/dev/null || true; fi
    mkdir "$1" 2>/dev/null || exit 1
    echo $$ > "$1/pid"
    [ -z "${2:-}" ] || : > "$1/all"
  ) 9>"$1.acq"
}
_kelp_slot2_ok() { [ -s "$L/pid" ] && [ ! -e "$L/all" ]; }
if [ -n "${KELP_LOCK_ALL:-}" ]; then
  until _kelp_take "$L" all; do sleep 5; done; _kelp_held1=$L
  until _kelp_take "$L2"; do sleep 5; done; _kelp_held2=$L2
elif [ -n "${KELP_LOCK_ANY:-}" ]; then
  while :; do
    if _kelp_take "$L"; then _kelp_held1=$L; break; fi
    if _kelp_slot2_ok && _kelp_take "$L2"; then _kelp_held2=$L2; KELP_TARGET=$_kelp_root/review-target-2; break; fi
    sleep 5
  done
else
  until _kelp_take "$L"; do sleep 5; done; _kelp_held1=$L
fi
export KELP_TARGET
trap 'for _kelp_d in "$_kelp_held1" "$_kelp_held2"; do [ -n "$_kelp_d" ] && [ "$(cat "$_kelp_d/pid" 2>/dev/null)" = "$$" ] && { rm -f "$_kelp_d/pid" "$_kelp_d/all"; rmdir "$_kelp_d" || true; }; done' EXIT
trap 'exit 1' INT TERM
