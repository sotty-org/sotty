// 输出那一半的探针（G11 A）：在被测的终端里跑，隔 50–150 ms（随机）把屏幕中间一块格子在 █ 和空格之间
// 切换一次，切换前一刻记下 mach_absolute_time（T0）。capture 在窗口外面看这块格子什么时候变了
// （SCStreamFrameInfoDisplayTime，T1），analyze.py 配对算 T1 - T0。
//
//   probe [--count 600] [--scene idle|scroll] [--out probe.tsv] [--seed N]
//
// --scene scroll：屏幕上四分之一设成滚动区域（DECSTBM），切换的间隙里每 5 ms 往里输出一行，格子在
// 滚动区域外面。
//
// 输出文件每行一次切换：序号、状态（1 是 █）、T0（mach_absolute_time 的原始 tick）。开头的 5 次是
// 校准（间隔 300 ms），状态列写成 c1/c0，analyze.py 用它们定亮暗的阈值，不算进结果。只记时间，不记
// 屏幕内容。

#include <mach/mach_time.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#define BLOCK_ROWS 7
#define BLOCK_COLS 9
#define CALIBRATION 5

static void put(const char *s, size_t n) {
    while (n > 0) {
        ssize_t w = write(STDOUT_FILENO, s, n);
        if (w <= 0) {
            perror("write");
            exit(1);
        }
        s += w;
        n -= (size_t)w;
    }
}

static void put_str(const char *s) { put(s, strlen(s)); }

static void sleep_ms(double ms) {
    struct timespec ts = {(time_t)(ms / 1000), (long)((ms - (time_t)(ms / 1000) * 1000) * 1e6)};
    nanosleep(&ts, NULL);
}

static uint64_t now_ns(void) { return clock_gettime_nsec_np(CLOCK_UPTIME_RAW); }

// 一次切换：整块写成一个 write，返回写之前的 mach_absolute_time。
static uint64_t toggle(int top, int left, int on) {
    char buf[BLOCK_ROWS * (16 + BLOCK_COLS * 3)];
    size_t n = 0;
    for (int r = 0; r < BLOCK_ROWS; r++) {
        n += (size_t)snprintf(buf + n, sizeof buf - n, "\033[%d;%dH", top + r, left);
        for (int c = 0; c < BLOCK_COLS; c++) {
            if (on) {
                memcpy(buf + n, "\xe2\x96\x88", 3);  // █
                n += 3;
            } else {
                buf[n++] = ' ';
            }
        }
    }
    uint64_t t0 = mach_absolute_time();
    put(buf, n);
    return t0;
}

int main(int argc, char **argv) {
    int count = 600;
    const char *scene = "idle";
    const char *out = "probe.tsv";
    unsigned seed = (unsigned)time(NULL);
    for (int i = 1; i + 1 < argc; i += 2) {
        if (!strcmp(argv[i], "--count")) count = atoi(argv[i + 1]);
        else if (!strcmp(argv[i], "--scene")) scene = argv[i + 1];
        else if (!strcmp(argv[i], "--out")) out = argv[i + 1];
        else if (!strcmp(argv[i], "--seed")) seed = (unsigned)strtoul(argv[i + 1], NULL, 10);
        else {
            fprintf(stderr, "probe: unknown option %s\n", argv[i]);
            return 2;
        }
    }
    int scroll = !strcmp(scene, "scroll");
    if (!scroll && strcmp(scene, "idle")) {
        fprintf(stderr, "probe: --scene is idle or scroll\n");
        return 2;
    }
    struct winsize ws;
    if (ioctl(STDOUT_FILENO, TIOCGWINSZ, &ws) != 0 || ws.ws_row < 20 || ws.ws_col < 20) {
        fprintf(stderr, "probe: needs a terminal of at least 20x20\n");
        return 2;
    }
    FILE *log = fopen(out, "w");
    if (!log) {
        perror(out);
        return 1;
    }
    srandom(seed);
    // 不回显、不按行缓冲：用户在测量中途按的键不会打乱屏幕。
    struct termios saved, raw;
    tcgetattr(STDIN_FILENO, &saved);
    raw = saved;
    raw.c_lflag &= ~(ECHO | ICANON);
    tcsetattr(STDIN_FILENO, TCSANOW, &raw);

    int rows = ws.ws_row, cols = ws.ws_col;
    int top = (rows - BLOCK_ROWS) / 2 + 1, left = (cols - BLOCK_COLS) / 2 + 1;
    int region = rows / 4;  // 滚动区域：第 1 到 region 行
    char head[64];
    put_str("\033[?25l\033[2J");
    if (scroll) {
        int n = snprintf(head, sizeof head, "\033[1;%dr", region);
        put(head, (size_t)n);
    }
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    fprintf(log, "# probe scene=%s rows=%d cols=%d block=%dx%d at %d;%d seed=%u timebase=%u/%u\n",
            scene, rows, cols, BLOCK_ROWS, BLOCK_COLS, top, left, seed, tb.numer, tb.denom);
    sleep_ms(1000);

    int on = 0;
    unsigned long line = 0;
    for (int i = 0; i < CALIBRATION + count; i++) {
        int calibrating = i < CALIBRATION;
        double wait = calibrating ? 300 : 50 + (double)(random() % 101);
        uint64_t until = now_ns() + (uint64_t)(wait * 1e6);
        while (now_ns() < until) {
            if (scroll) {
                char text[256];
                int n = snprintf(text, sizeof text, "\033[%d;1H\nsotty latency probe scroll %lu ", region,
                                 line++);
                for (int fill = cols - 40; fill > 0 && n < (int)sizeof text - 1; fill--) text[n++] = 'x';
                put(text, (size_t)n);
            }
            uint64_t left_ns = until > now_ns() ? until - now_ns() : 0;
            sleep_ms(scroll && left_ns > 5000000 ? 5 : (double)left_ns / 1e6);
        }
        on = !on;
        uint64_t t0 = toggle(top, left, on);
        fprintf(log, "%d\t%s%d\t%llu\n", i, calibrating ? "c" : "", on, (unsigned long long)t0);
    }
    sleep_ms(500);
    fclose(log);
    put_str("\033[r\033[2J\033[H\033[?25h");
    tcsetattr(STDIN_FILENO, TCSANOW, &saved);
    return 0;
}
