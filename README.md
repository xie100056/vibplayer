# vib_player

小米手环 10 Pro（`miwear.watch.p67`，固件 3.101.043）的震动音乐播放模块。
它把音乐变成马达能播放的采样，交给系统自带的 `haptic_rtp` 后端驱动线性马达。

- 模块 id：`vib_player`
- 版本：`1.1.0`
- 启动器名称：`vibmusic`
- Canopus 模块 ABI：2
- 目标固件：`xiaomi-band-10-pro-3.101.043`

---

## 1. 它做什么

1. 手机把音频转成 **12000 Hz、有符号 8 位、单声道、裸采样** 文件。
2. 手机通过 CanopusConnect 把文件传进模块私有目录。
3. 模块把这个文件交给参考后端 `/dev/haptic_rtp` 播放。
4. 模块提供三个手环页面用于浏览、播放和整理。

模块**不自己驱动马达**。它依赖系统里的 `haptic_rtp` 模块，后者才是唯一能
操作马达的东西。没有 `haptic_rtp`，本模块只能开机但不能发声。

---

## 2. 运行控制流程

### 2.1 生命周期

| 阶段 | 入口 | 行为 |
|---|---|---|
| 加载 | `canopus_mod_prepare` | 校验固件标识；不打开任何设备 |
| 启用 | `canopus_mod_activate` | 打开参考后端，失败也不拒绝启用 |
| 停用 | `canopus_mod_deactivate` | 停止播放并释放句柄 |
| 卸载 | `canopus_mod_stop` | 同上，并清空运行状态 |
| 心跳 | `canopus_mod_query` | 上报状态、错误码、播放计数 |

设计约束：**启用失败不得阻止模块加载**。这样即使用户没装 `haptic_rtp`，
界面仍然能显示出来并告诉用户原因，而不是在启动器里凭空消失。

### 2.2 启动器注册

模块向系统注册一个启动器条目，带三个页面：

| 序号 | 页面名 | 用途 |
|---|---|---|
| 0 | `vib_player_library` | 曲库列表 |
| 1 | `vib_player_player` | 播放器 |
| 2 | `vib_player_collection` | 歌单 |

- 显示名：`vibmusic`
- 图标：模块自己写出的 `/data/canopus/m.vib_player/appicon.bin`

注册**只在 `install_stage` 里做一次**。这是硬性约束：`register_app` 会触发
注册表落盘（flash 写入），如果在蓝牙回调线程或定时器线程里调用会直接把系统
写崩。所有平台入口都串行化到 UI 所有者的线程上。

### 2.3 播放握手

播放一首曲子是四个命令，顺序固定，不能调换：

```
控制通道  stop          (2)
RTP 通道  clear         (op 6)
RTP 通道  configure     (op 7, 采样数, 音量, 路径)
控制通道  start         (1)
```

必须先 `clear` 再 `configure`：`clear` 会把后端状态置 0，而 `start` 只接受
状态 2/4/6。顺序反了 `start` 会被拒绝。

### 2.4 音量

后端在**每个采样**上做增益：

```
out = sign(s) * ((|s| * volume + 50) / 100)
```

`volume` 写在 op 7 的载荷里，上限 **100**，超过 100 后端会**整帧拒绝**，
不是钳制。所以 100 就是 1.0 倍，是这条路径能到的最大值，没有放大级。

后端没有"实时改音量"命令。音量变化只能**重新下发 op 7 再启动**，因此
调音量会让当前曲子从头重放。

### 2.5 文件与路径

后端只接受以 `/data/` 开头的绝对路径。模块的私有目录是：

```
/data/canopus/m.vib_player/
    library.json
    appicon.bin
    tracks/<id>/haptic.pcm
    tracks/<id>/cover.bin
    tracks/<id>/lyrics.lrc
```

路径校验由后端自己做：字节 `<0x20`、反斜杠、`..` 和前 6 字节不是 `/data/`
全部拒绝。**后端不检查扩展名**，所以文件名可以任意，但内容必须是裸采样的。

### 2.6 采样格式

| 项目 | 值 |
|---|---|
| 采样率 | 12000 Hz（固定，后端只认这个） |
| 位深 | 有符号 8 位 |
| 声道 | 单声道 |
| 头部 | 无 |
| 最大字节数 | 3,600,000（= 300 秒） |

采样率不是可选项：后端的时长计算是 `总数 / 12000`，状态查询也固定上报 12000。

---

## 3. 页面与 UI

- 三个页面都由模块自己用 LVGL 绘制，运行在页面所有者线程。
- 刷新定时器 100 ms，驱动进度条、歌词高亮和曲库轮询。
- 只在页面可见且可交互时才做重活，切走后立即停。
- 长列表分批构建，每帧有预算上限，避免打开大曲库时卡死。

---

## 4. 与手机端的协议

`lyra-protocol` 定义帧格式，模块 id 固定为 `vib_player`。

| 常量 | 值 | 含义 |
|---|---|---|
| `VERSION` | 2 | 协议版本 |
| `MIN_VERSION` | 1 | 可接受的最低版本 |
| `FRAME_MAX` | 480 | 单帧上限 |
| `DATA_MAX` | 464 | 单帧数据上限 |
| `WINDOW` | 16384 | 流控窗口 |
| `PROGRESS_STEP` | 4096 | 进度上报步长 |
| `MAX_AUDIO_BYTES` | 64 MiB | 音频资产上限 |
| `MAX_COVER_BYTES` | 256 KiB | 封面上限 |
| `MAX_LYRICS_BYTES` | 64 KiB | 歌词上限 |

握手：手机先发 `HELLO`，模块回版本与能力；版本不匹配时导入被拒绝。
之后按 `BEGIN` / `DATA` / `ASSET_END` 传资产，模块逐块确认。

---

## 5. 错误码

| 值 | 含义 |
|---|---|
| 0 | 成功 |
| -3 | 表满 / 空间不足 |
| -11 | 暂时无数据，可重试 |
| -21 | 内存不足 |
| -22 | 参数非法（路径、采样数、音量越界） |
| -26 | 启动器注册被拒（id 冲突） |
| -5 | I/O 错误 |

阶段码 `STAGE_*`（1..7）用来定位导入流程卡在哪一步。

---

## 6. 已知限制

1. **必须有 `haptic_rtp`**。缺它则模块不发声，但界面仍可用。
2. **采样率不可调**。后端写死 12000 Hz。
3. **音量为 1.0 倍上限**。无法再放大；响度只能靠内容本身的能量分布改善。
4. **调音量会重头播放**。后端没有实时增益命令。
5. **启动器 id 由安装顺序决定**。原版 Lyra Player 与本模块共用同一条目机制，
   先装原版、再装本模块才能共存。
6. **曲目上限** 由 3,600,000 字节决定，即 300 秒。
7. **不支持运行时卸载回调**。`FLAG_APP_UNREGISTER_REBOOT_REQUIRED` 已置位，
   卸载后需要重启。

---

## 7. 目录结构

```
crates/
    lyra-protocol/          帧格式、CRC、常量
    lyra-transfer/          导入发送端（分块、重传、窗口）
    lyra-player-core/       平台无关：模型、播放状态机、布局、视图
    lyra-player-device/     设备后端
        src/module.rs       模块描述符与生命周期
        src/target/
            haptic.rs       /dev/haptic_rtp 与 /dev/haptic_control 封装
            audio.rs        打开/转换/挂载音频
            native_app.rs   启动器注册与页面描述符
            ui/             LVGL 页面
Canopus.toml                打包元数据
```

---

## 8. 构建

### 8.1 依赖

- Rust 工具链（edition 2024，`rust-version = 1.85`）
- `thumbv8m.main-none-eabi` 目标：
  `rustup target add thumbv8m.main-none-eabi`
- Canopus SDK，需要位于本仓库**上一级**目录下：

```
<parent>/
    Canopus/sdk/rust/{canopus-abi, canopus-runtime, canopus-target-private}
    vib_player/          <- 本仓库
```

三个 `path = "../../../Canopus/sdk/rust/..."` 依赖按这个相对位置解析。

### 8.2 命令

```
cargo build --release --target thumbv8m.main-none-eabi \
  -p lyra-player-device --no-default-features \
  --features target-xiaomi-band-10-pro-3-101-043
```

产物是 ELF 目标文件，经链接、去调试段、写入 CMI 回执后打包成 `.canopus`。

### 8.3 平台注意事项

**路径不要含非 ASCII 字符。** mingw 在链接阶段处理中文路径会失败
（`linking failed` / `No such file or directory`），把整个仓库放在纯英文
路径下即可。

**Windows 主机侧链接。** 如果宿主机只有 sjlj 版 mingw，而
`x86_64-pc-windows-gnu` 期望 SEH，链接 build script 会因为 `libgcc_eh.a`
缺少 SEH 符号而失败。解决办法是给宿主机目标指定一个包装脚本，把 Rust 自带的
`libgcc_eh.a` 追加进去：

```toml
[target.x86_64-pc-windows-gnu]
linker = "<你的包装脚本>"
```

这个设置只影响宿主机构建脚本，**不影响发往手环的产物**，所以仓库里没有内置
路径；纯 Linux / macOS 或 SEH 版 mingw 环境不需要它。

---

## 9. 安装顺序

1. 安装 `haptic_rtp`（参考后端）
2. 重启
3. 安装 `vib_player`
4. 重启
5. 手机上安装配套插件并导入音频

本模块与 `haptic_rtp` 是**两个独立模块**，前者依赖后者，装反了不会出声。
