# 本地 AI 与模型

> ColaNasOs 的 AI 能力**全部在用户本机推理**，图片不上传、不出网。
> **v2.0.0 起服务端 AI 由 Rust `colanas-ai` 在服务端进程内直接推理**（`ort 2.0.0-rc.15` 动态加载随包 ONNX Runtime 1.20 DLL），不再使用 Node sidecar；FFmpeg 与翻译 / TTS 也由 Rust（`colanas-media` / `colanas-llm`）直接调度。
> 模型随安装包分发在安装目录 `resources/models`（源码运行时位于 `vendor/models/`，不入库），翻译 / TTS 可在应用内按需下载。

## 能力一览

| 能力 | 实现 | 入口 |
| --- | --- | --- |
| 人脸检测与对齐 | ONNX Runtime | 相册 → 智能相册（人脸） |
| 人脸聚类与人物关系 | ONNX Runtime + 端侧聚类 | 同上 |
| 场景识别（365 类） | ONNX Runtime | 相册 → 智能相册（场景） |
| 语义检索（以图搜图 / 以文搜图） | CLIP（视觉塔 + 文本嵌入） | 相册 → 搜索 |
| 文字识别（OCR） | ONNX Runtime | 相册 → 图片文字 |
| 活动 / 事件识别 | 零样本视觉编码器 | 相册 → 智能相册 |
| 短文本翻译 | llama.cpp `llama-server` | 客户端翻译功能 |
| 语音合成（TTS） | llama.cpp `llama-tts` | AI 播客朗读 |

## 随包分发的模型

| 模型 / 目录 | 用途 | 运行时 |
| --- | --- | --- |
| `faces/faceLandMark` | 人脸检测与 106 点关键点、人脸对齐 | ONNX Runtime |
| `faces/edgeface` | 512 维人脸特征向量（聚类 / 检索） | ONNX Runtime |
| `places365`（ResNet50） | 365 类场景分类 | ONNX Runtime |
| `clip`（视觉塔 + 文本嵌入） | 语义检索、场景打分与图像特征 | ONNX Runtime |
| `ppocrv6`（det / cls / rec） | 图片文字识别 | ONNX Runtime |
| `activity`（零样本视觉编码器 + 候选标签文本嵌入） | 活动 / 事件识别 | ONNX Runtime |
| `mt`（Qwen3-1.7B GGUF） | 本地短文本翻译 | llama.cpp `llama-server` |
| `qwen3-tts`（Qwen3-TTS-12Hz-1.7B GGUF） | 语音合成（配合内置音色） | llama.cpp `llama-tts` |

> 翻译与 TTS 权重合计约 1.4 GB，**不随安装包分发**，在应用内按需下载。
> 模型版权归各自作者所有，按各自许可证使用（见 `docs/06-产品与运维.md` 的第三方清单）。

## 为什么不用云 API

| 收益 | 说明 |
| --- | --- |
| 隐私 | 照片是全家最敏感的数据，不出本机就没有泄露面 |
| 成本 | 没有按次计费，没有 API Key 过期问题，离线可用 |
| 可用性 | 断网、墙内外网不稳定都不影响相册功能 |
| 合规 | 家庭照片不过第三方服务器，省掉一堆数据出境说明 |

## 两个踩过坑的地方

### 1. ONNX 版本不能随便升（Rust 侧同样冻结 1.20）

实测 ONNX Runtime **1.30 在 Windows + DML 上硬回归**：`webgpu` 与 `dml` 互斥导致会话全废、CLIP 直接崩进程、DETR/SigLIP 慢约 90%。

**结论：继续用 1.20**。Rust `colanas-ai` 通过 `ort 2.0.0-rc.15` 的 `load-dynamic + api-20` **动态加载与旧版 onnxruntime-node 完全相同的 `onnxruntime.dll`（1.20）**；不要使用 `ort` 默认下载的 1.31+，也不要升级随包 DLL，否则量化算子精度会漂移。执行提供程序必须显式排除 `webgpu`。

### 2. 没有 GPU 也能跑

ONNX 走 CPU 也能工作（可选 DirectML 加速），只是慢。应用里会先探测硬件能力（`sidecars/gpu/gpu-probe.ps1` / `colanas-sys` GPU 探测），按结果选择执行提供程序；探测结果落盘缓存。

> 相关：媒体硬件编码器探测由 Rust `colanas-media` 负责（转码用），与 AI 推理探测是两回事。缓存命中后第二次启动不再重复探测。

### 3. 模型下载与复用（纯 Rust）

`colanas-llm` 用纯 Rust 实现流式下载（Range 续传 + 校验 + zip 解压），不再依赖 Node / Python。翻译 / TTS 模型约 1.4 GB，首次在应用内按需下载；下载完成后自动替换到当前模型目录，旧版已下载模型会被正确复用（2.0.0 修复）。

## 相关页面

- [服务端内核](Server-Kernel) —— Rust `colanas-ai` / `colanas-media` / `colanas-llm` 如何工作
- [功能模块](Modules) —— 相册与 AI 播客
- [贡献与许可](Contributing) —— 第三方组件与许可口径
