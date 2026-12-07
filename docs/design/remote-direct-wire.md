# 直连实验协议 v2

这是首条可验证链路，不是最终公开协议。TLS 1.3/TCP，关闭 Nagle；每帧为 4 字节网络序长度加 UTF-8 JSON，最大 4 MiB。客户端凭外带配对内容固定证书 SHA256，TLS 成功之后才发送随机256位token；证书不匹配不得发送token。配对身份（证书、私钥、token）持久保存（Release在钥匙串，Debug在状态目录的文件，见`remote-qr-pairing.md`§5），停了再开、重启Sotty都不变，只有Reset Pairing换新；关闭共享断开全部连接。用户显式开始共享（面板或`sotty remote start`）才监听，不默认开放端口；从面板开过以后，每次启动按上次的网络继续监听，直到Stop。

配对JSON：`{"version":2,"host":"sotty-mac.local","port":9237,"fingerprint":"lowercase hex sha256 of DER certificate","token":"64 lowercase hex chars","addresses":["192.168.1.2"]}`。host允许IP、`.local`名或MagicDNS名。`addresses`可选（空时省略，version不变，旧客户端忽略）：连不上host（比如`.local`解析不了）时按顺序试的IP，主网卡的在前，最多4个；端口都是`port`。TLS服务名固定sotty.local，证书包含该SAN。token和私钥不进Debug/日志，配对文件0600；iOS凭据只存Keychain。

请求：每条带唯一整数id和type。除hello外均须已认证。输入和resize共享每个实例lease从1开始的全局seq（跨pane连续），客户端连续发送，不等待逐键ACK。

- `hello`: version=2, token, device
- `catalog`
- `watch`: terminal（数字pane ID）, rows（视图高度）
- `unwatch`: view
- `acquire`: 只带id，接管整个Sotty实例；不调整任何pane尺寸
- `renew` / `release`: lease
- `input`: terminal, lease, seq, input（见下）
- `resize`: terminal, lease, seq, cols, rows, cell_width, cell_height

input对象kind取值：`text`/`paste`带text；`key`带key字符串和mods整数（shift=1,alt=2,control=4,super=8），key支持Enter,Tab,Backspace,Escape,ArrowUp,ArrowDown,ArrowLeft,ArrowRight,Home,End,PageUp,PageDown,Delete；也可为单个Unicode字符（用于Ctrl+C等）；按键是一次tap，由Host按终端模式编码press/release，不暴露物理键up协议；`focus`带focused布尔。

响应和事件：
- welcome: id, version=2, host_epoch（随机字符串）；可选 host、addresses：Mac 现在的配对地址（同此刻的二维码），手机用它更新存着的配对，Mac 换网络后不用重新扫码
- catalog: id, control对象（owner/device/connected/mine，mine按接收连接计算），terminals数组，每项terminal,tab,title,cwd（可null）,cols,rows,owner字符串（local/remote/unowned）,device（可null）,connected布尔,exited布尔
- watching: id, view
- control: id,lease
- ack: id,status（ok/accepted/written/canceled/partial/failed）,written（字节数，默认0）；accepted不等于程序执行完成。输入最终receipt可再发同id的ack。
- error: id（可null）,code,message（固定英文，不包含token/输入）
- state: view,revision（本view单调）,cols,rows,foreground/background（RGB u32）,cursor（row,col,visible）,lines（逐行glyph数组）。glyph：col,text,width（1或2）,fg,bg（RGB u32）,flags（bold=1,italic=2,underline=4,inverse=8,strike=16）。空白默认背景格可省略；宽字续格不发；字形边界和列宽由Host决定。首版不传图片、选区。v2与v1不兼容，升级Mac和iOS后重新导出配对信息。

state均为独立完整快照，避免丢旧待发状态后破坏delta依赖。待发送状态每view最多一份，覆盖旧目标；正在传的帧必须完成。可靠响应队列有界，溢出关闭连接；读写独立，不能因大state写阻塞读取按键。超长frame、认证失败、握手/写入超时关闭连接。连接/订阅/输入都有上限。认证之前的连接另有上限和退避（见实现边界）。

watch句柄随连接失效，重连先catalog/watch，不能恢复旧lease或重放未确认输入。iOS进入后台即断连，回前台显式重连/接管。正常租约10秒，控制时每3秒renew。watch/unwatch只订阅内容，切pane不释放实例lease；输入/resize必须已watch该pane，切换后先resize再输入。任何Mac窗口的Take Back Control都收回整个实例，所有现有及之后新建的pane均受该控制域约束。未显示pane不改成手机尺寸，被控制期间也不跟桌面布局，保持原尺寸（终端区被遮罩盖住）；收回时恢复最新桌面尺寸。手机的tab布局本地持有，不同步桌面布局。

## 实现边界

- 认证之前：最多8条未认证连接，同一IP最多2条，超出的接了就关，不做TLS。认证失败（TLS失败、token不对、超时）的IP退避，1秒起每次翻倍，最多60秒，退避中的连接接了就关；认证成功清掉这个IP的记录，10分钟没有新的失败也忘掉；记录最多256个IP，满了丢最旧的；退避的warn日志每分钟最多一条。Reset Pairing换新的服务端，记录一起清掉。
- 16条已认证连接（认证之后才占名额，满了的连接关掉，不算认证失败）；每连接最多8个view、64个待处理请求和64条可靠响应。配额满时关闭连接，禁止无界积压。
- 请求帧最大64 KiB；text/paste最大16 KiB；设备名最大256字节。watch高度1–256行；接管尺寸最多512列、256行且总格数不超过16,384。
- state每view独立发布，首帧立即取快照，后续持续输出最多每8 ms取一次；空闲不轮询内容。发布不消费桌面损伤状态，也不依赖桌面完成绘制。编码在终端锁外完成。
- 首帧须在对应watching整帧写完后发送。unwatch先停止worker，再删除待发状态；正在写入的旧帧仍可能到达，客户端按view过滤。
- TLS握手加hello合计超时5秒；单帧写入超时5秒；请求空闲超时30秒。只读客户端也每3秒请求catalog，控制客户端每3秒renew。
- 元数据变化通过id=0的catalog推送，最多每秒更新一次；控制权变化触发及时更新。pane/tab归属只作目录信息，手机布局自定。
- 网络断开在网络线程撤销当前输入代际，不等待主线程；撤销保持失效，直到显式授予新的控制代际。已经写入PTY的字节不可撤回。
- 初版仅传当前live窗口内容；不传滚动历史、图片、链接元数据或鼠标事件。全量状态的带宽开销需要后续真实网络测量，再决定是否引入增量编码。
- 字体：最多列8个文件，单个不超过64 MiB，每块原始数据最多64 KiB，每连接同时最多2个`font`请求在途，回复整帧写出去才算结束，所以连发请求最多让2个大块排在可靠队列里；在途请求占用该连接64个待处理请求的额度。`font`在网络线程（tokio blocking池）直接按清单读文件，不经主线程和终端锁。哈希在后台线程计算，按路径和文件身份（大小、修改时间、inode）缓存；第一台手机认证后、`[font] family`变化、下载发现文件变了时重扫（没有手机连过就不算），有连接时每60秒复查一次；扫描进行中又要求重扫（例如停止后马上重新开始共享）时，当前扫描结束后补扫一次。文件身份与登记时不同即回`font_changed`。
- 列出的字体：主字体（找不到时同渲染退回Menlo）四种样式实际对应的文件，去重；主字体本身没有Nerd图标（U+F07B）时，再加自动探测到的第一个Nerd Font的常规字重（roles为`symbols`）。`[font] fallback`里的字体不列。`/System/Library/`下的系统字体不列（手机有自己的系统字体，Apple字体的许可也不允许拷到别的设备上），所以主字体是Menlo时只剩自动探测到的Nerd Font。
- `window_index`按窗口最近成为key window的先后排，从没成为过的按打开顺序排在后面；不是真实的窗口层级。
- `terminals`按`tabs`的顺序、tab内按pane树的顺序排；不在任何窗口里的排在最后。`rect`不受放大影响，始终给出全部pane的分屏位置。tab的`bypass`与tab条相同：只在有状态时、且是显示出来的那个状态所属的pane绕过权限确认时为true。
- 分组`key`：按状态为`needs_attention`/`working`/`other`，按文件夹为`folder:<项目根路径>`。
- `folders`：重名的项目根在所有窗口的文件夹之间区分标题（侧栏只在本窗口里区分），手机看到的是一份清单。`new_tab`的`folder`按发给这个连接的最后一份catalog查，Host只用自己登记的目录。
- `new_tab`/`close_tab`的额度在网络线程执行，超出的直接回`busy`，不进主线程；一次请求在它的回复整帧写出去以后才算完成。没有终端窗口时走New Window的路径，回复等窗口开好、tab开出来；窗口10秒内没开出来、前端不能开窗口、shell起不来时回通用错误（`code`为`Unsupported`，与其他请求失败时相同），名额随之让出。
- `close_tab`关掉最后一个窗口的最后一个tab时，按Mac的规则Sotty退出，共享随之停止；`tab_closed`在退出之前入队，但不保证写出去。

## 本地试用

使用本分支构建Mac端及CLI，在该Sotty的终端中执行：

```sh
sotty remote start --bind 0.0.0.0:9237 --host 192.168.1.2 --output "$HOME/sotty-pairing.json"
```

`--host`填写手机可访问的Mac地址。自建Tailscale可填Mac的Tailscale IP或MagicDNS名，并把`--bind`限制到对应本机地址。这里直接使用系统网络，不内嵌VPN，不创建云服务。

配对文件包含访问凭据。通过用户选择的文件传递方式交给手机，在Sotty iOS的配对页面粘贴其JSON内容；不要放进代码仓库或公开链接。**导入手机以后删掉这个文件**：配对一直有效到在面板里点Reset Pairing，文件留着就是一份长期凭据（`sotty remote start`写完文件也会打一行这样的提醒）。停止共享执行`sotty remote stop`。命令行和面板用同一份持久身份：再次开始共享证书和token不变，手机不用重新导入；要换新的，在面板里点Reset Pairing。命令行开的共享不记，下次启动不自动恢复；面板正在共享时`sotty remote start`报错。也可以直接用面板（菜单Sotty > Share to iPhone…）扫码配对，见`remote-qr-pairing.md`。iOS开发、签名和运行见独立`sotty-ios`仓库README。

## 真机验收（自动验证不能代替）

1. 同一局域网导入配对文件：看到现有terminal目录，切换pane后显示正确内容；Mac和手机布局互不覆盖。
2. 手机上Take Control，输入、中文组字、工具条特殊键、原生菜单粘贴及硬件Cmd-V；在支持bracketed paste的程序中检查多行粘贴不会被当作逐行键入。
3. 转屏与键盘显示/隐藏，运行全屏终端程序检查尺寸；Mac显示控制设备，可鼠标或VoiceOver执行Take Back Control，手机旧输入立即失效。
4. 切后台、断网、Mac停止共享，确认手机不继续输入；重新连接后须重新watch/acquire，不重放断线前输入。
5. 在自建Tailscale两端重复连接与输入；记录网络往返延迟和手机输入到实际屏幕显示的延迟。loopback互通不能替代这一步。

## v2 扩展：tab 结构与字体（2026-10-27）

只加可选字段和一个新请求，`version` 仍是 2。旧客户端忽略不认识的字段；旧 Host 不发这些字段，客户端按缺省处理（没有 `tabs` 时按 `terminal.tab` 自行分组，没有 `fonts` 时不提供下载）。

### catalog 新增

`catalog` 响应（含 id=0 的推送）新增两个数组；内容变化参与现有的"变了才推送、最多每秒一次"判断。

`tabs`：Mac 上所有终端窗口的 tab，每项：

- `tab`：与 `terminals[].tab` 相同的 ID
- `window`：窗口 ID（同一进程内稳定，整数）；`window_index`：窗口前后顺序，0 为最前
- `index`：在该窗口 tab 列表里的位置，从 0 起
- `active`：是否是该窗口当前的 tab
- `title`：tab 标题（与 Mac tab 条显示的相同，已去掉 agent 状态字形）
- `group`：Mac 侧栏当前分组，`{"key":"<不透明字符串>","title":"sotty"}`；该窗口没有开分组时为 null。key 只用于把同组的 tab 放在一起，不解析
- `focused`：该 tab 里有焦点的 pane ID（可 null）
- `status`：tab 汇总状态，取值 `working` / `blocked` / `done` / `done_seen` / `error` / `bell`，无状态为 null；规则与 Mac tab 条一致
- `bypass`：前台 agent 是否以绕过权限确认的方式启动

`terminals[]` 每项新增：

- `rect`：`[x, y, w, h]`，该 pane 在所属 tab 布局里的归一化矩形（0–1，保留 4 位小数），按 pane 树顺序。tab 只有一个 pane 时为 `[0,0,1,1]`
- `status`：该 pane 自己的状态，取值同上（不含 `bell`），无状态为 null

`fonts`：Host 终端实际使用、手机可以下载的字体文件，最多 8 项。只列出终端渲染正在用的字体（主字体、自动探测到的 Nerd Font），不开放其他系统字体；`/System/Library/` 下的系统字体也不列。每项：

- `font`：文件内容的 SHA-256（64 位小写十六进制），同时作为下载 ID 和客户端缓存键
- `family`、`style`：显示用名字
- `roles`：数组，`primary`（终端主字体）和/或 `symbols`（提供私用区图标的 Nerd Font）
- `bytes`：文件大小，上限 64 MiB；超过的不列出
- `format`：`ttf` / `otf` / `ttc`

哈希在 Host 后台线程计算并按路径加修改时间缓存；还没算完的字体先不列出，算完后随下一次 catalog 推送出现。

### 新请求 `font`

`{"type":"font","id":N,"font":"<sha256>","offset":<u64>}`，需已认证，不需要控制权。

响应 `{"type":"font_chunk","id":N,"font":"<sha256>","offset":<u64>,"total":<u64>,"data":"<base64>"}`。每块原始数据最多 64 KiB，最后一块可以更短；`offset + 解码长度 == total` 表示结束。

- `font` 必须是当前 catalog 列出的 ID，否则 `error`，code `unknown_font`。Host 只按自己的清单映射到文件路径，客户端给不出路径。
- 每个连接同一时刻最多两个未完成的 `font` 请求，一块的回复整帧写出去才算完成；第三个返回 `error`，code `busy`。客户端应收到一块再请求下一块，两个名额留出余量，守规矩的客户端不会碰到 `busy`；不等回复连发的客户端也最多让两块排在其他响应前面。
- 文件读取在终端锁外、主线程外完成。读取失败或文件在下载中被替换，返回 `error`，code `font_changed`；客户端以整体 SHA-256 校验为准，校验不过就丢弃。
- `offset` 超出文件大小返回 `error`，code `bad_offset`。

客户端只在用户确认后下载，缓存按 SHA-256 存，不再重复下载。

## v2 扩展：新建和关闭 tab（2026-10-28）

只加可选字段和两个新请求，`version` 仍是 2。旧 Host 不发 `folders`；旧 Host 解析不了的请求（不认识的 `type`、多出的字段）不回 `error`，直接断开连接。所以客户端只在 catalog 里有 `folders` 时才显示新建入口、才发 `new_tab` 和 `close_tab`。

### catalog 新增 `folders`

可以在里面新建 tab 的文件夹，按 Mac 侧栏文件夹分组的顺序，最后一项总是主目录，标题 Home；最多 32 项。不管侧栏当前按什么分组都照样给（从现有 tab 的项目根推出，规则与侧栏按文件夹分组相同）。项目根就是主目录的（在 ~ 里、上面没有 .git 的 tab）不另列一项，归到最后的主目录。每项：

- `key`：不透明字符串。文件夹分组的 key 与 `tabs[].group.key` 相同。主目录的 key 是 `"home"`；若某个 tab 的文件夹分组就是主目录，则用该分组的 key（`folder:<主目录>`），使 `group.key` 总能匹配。判断项目根是不是主目录时按路径比，`$HOME` 结尾的斜杠不算；主目录这一项的 key 和 `path` 都不带结尾斜杠（是分组时照该项目根的写法）。`new_tab` 对主目录的两种 key 都接受，不管当前 catalog 列的是哪一个：主目录成为或不再是分组时，按旧 catalog 发出的请求照样开在主目录
- `title`：显示用名字，与侧栏分组标题相同；Home 是 `"Home"`
- `path`：绝对路径，只用于显示

### 新请求 `new_tab`

`{"type":"new_tab","id":N,"lease":L,"folder":"<folders[].key>","window":<tabs[].window>|null}`

- 需要控制权：`lease` 必须是本连接当前有效的实例租约，否则 `error`，code `not_controlling`。客户端在只读时先 `acquire`，拿到 lease 再发。
- `folder` 必须是当前 catalog 里列出的 key（主目录的两种 key 都算，见上），否则 `error`，code `unknown_folder`；catalog 里没有主目录（Host 没有 `HOME`）时 `"home"` 也是 `unknown_folder`。Host 只按自己的清单映射到路径，客户端给不出路径。目录已不存在时也是 `unknown_folder`。
- `window` 为 null 时用最近成为 key window 的终端窗口（`window_index` 为 0）；给了但不存在时 `error`，code `unknown_window`；没有任何终端窗口时新开一个窗口。
- 没有终端窗口时，等新窗口开好才回复；那时本连接已经不控制实例（Mac 收回了控制、租约过期）的话不开这个 tab，回 `error`，code `not_controlling`，窗口照 Mac 上的 New Window 开。
- 新 tab 加在窗口 tab 列表末尾并成为该窗口的当前 tab，shell 按用户配置启动，工作目录是该文件夹。不把 Sotty 切到前台、不改变 key window。新 pane 和其他 pane 一样归当前控制者所有。
- 成功响应 `{"type":"tab_opened","id":N,"tab":T,"terminal":P}`；新 tab 随下一次 catalog 推送出现，客户端可以先 `watch` P。

### 新请求 `close_tab`

`{"type":"close_tab","id":N,"lease":L,"tab":T}`

- 需要控制权，同上（`not_controlling`）。
- `tab` 不存在时 `error`，code `unknown_tab`。
- 和在 Mac 上关闭 tab 走同一条路径（挂断进程等），但 Mac 上不弹关闭确认：确认由手机负责。关掉窗口最后一个 tab 时窗口跟着关，规则与 Mac 相同。
- 成功响应 `{"type":"tab_closed","id":N,"tab":T}`。

### 限速

`new_tab` 和 `close_tab` 共用：每个连接同一时刻最多一个未完成的请求，每秒最多 2 个；超出返回 `error`，code `busy`。

## v2 扩展：副本流（2026-12-03）

只加可选字段和两个新请求，`version` 仍是 2。做法和理由见 `remote-replica.md`。

- `mirror`：`{"type":"mirror","id":N,"terminal":P,"replica":V,"from":S|null}`，不需要控制权。`replica` 是客户端终端内核源码的哈希（`sotty_vt::REPLICA_VERSION`，`sotty-vt` 的 `build.rs` 算），和这个终端的内核不同时回 `error`（`Unsupported`）：手机和 Mac 是同一份源码才订阅得上，不兼容旧版本。和 `watch` 共用每连接 8 个 view 的上限，回 `watching`，用 `unwatch` 关。
- 之后 Host 按顺序发 `{"type":"mirror","view":V,"frames":[…]}`。帧的 `kind`：
  - `snapshot`（`seq`、`data`、`cell_width`、`cell_height`）：内核导出，base64，整个换掉副本；格子的像素不在导出里，副本按这两个字段建（图片占几格按它算）；
  - `output`（`seq`、`data`）：PTY 输出，base64；
  - `resize`（`seq`、`cols`、`rows`、`cell_width`、`cell_height`）：改尺寸，Mac 只改字号时格子数不变、像素变。
  - `digest`（`seq`、`value`）：流到 `seq` 为止时 Host 状态的校验值（活动区每一格、光标、输入用的模式，16 位十六进制）。Host 追上流尾、流又往前走了时带一个，最多每 250 ms 一个。客户端到了同一个位置算自己的，对不上就丢掉副本，不带 `from` 重新订阅。

  `seq` 是帧开始的位置，输出按字节计，一次改尺寸计 1；每帧接着前一帧。`from` 在 Host 的日志里（默认留最近 1 MiB 输出）时第一条就是后面的帧，不发快照，否则先发快照。快照最多 2 MiB 原始字节：先带 5,000 行历史，超了降到 1,000、200、0 行；连一屏都超了回 `error`（`StateTooLarge`）并停发。
- `mirror_ack`：`{"type":"mirror_ack","id":N,"view":V,"seq":S}`，副本用到了哪里，不回复。每个 view 最多发出 512 KiB 还没确认的输出（`MIRROR_WINDOW`）和 4 条还没确认的 `mirror`（`MIRROR_IN_FLIGHT`），客户端每收到一条就确认。落后到 Host 的日志外面时 Host 自己重发快照。
- `from` 只在 Host 没重启过时有意义（位置从 0 重新数）：客户端记下读到位置时的 `host_epoch`，重连的 `welcome` 里 epoch 一样才带 `from`。Host 只按 [上一份快照的位置, 已发出的位置] 之间的确认算窗口。
- Host 不经输出改了终端（Mac 上 ⌘K、换主题、子进程退出、换光标样式、图片策略）时日志作废，每个副本收到一份新快照。
- 一个终端没有副本 view 了，Host 放掉它的日志。
- `input` 新增 kind `wheel`（`lines`、`col`、`row`）：手机上竖着拖了 `lines` 行（正数往回看），手指在第 `row` 行第 `col` 列。Host 按终端当前的模式处理，规则和 Mac 上的滚轮相同（`mouse::wheel_target`）：程序开了鼠标上报就编码成滚轮事件，备用屏幕开了 1007 就转成方向键，一次最多一屏；该滚视口的时候什么也不发，手机滚自己的副本。和别的输入一样要控制权。旧 Host 不认识这个 kind，会断开连接，客户端只在 catalog 有 `replica` 时发。
