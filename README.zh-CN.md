[English](README.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | **简体中文**

# bmo-eye

平台的视觉单元：三种模式共用一种请求与应答形式。它本身不带任何模型——每种模式都询问平台为读图设置的智能体，
该智能体的服务商和模型在控制台中选择。

| Mode | CLI | What it reads |
| --- | --- | --- |
| watch | `bmo watch` | 视频：文件、视频或视频页面 URL（包括 YouTube）；场景、画面中的文字、语音 |
| see | `bmo see` | 图片：照片、截图、图表，可一次多张 |
| read | `bmo read` | 文档：扫描件、PDF、含文字和表格的页面（OCR） |

每种模式先询问读图智能体；如果调用方提出要求且其模型能原生处理该输入，再交给调用方自己的模型。智能体无法回答时，会说明原因以及在哪里选择。
视频的语音在工作台节点的 CPU 上识别；视觉单元不占用任何显卡。
除非另有说明，平台上的每个智能体查看图片或视频时都先经由 bmo-eye。

权威说明位于 `docs/`：API、各模式及其链、它所借助的引擎、以及计划。归档文档和
呈给所有者的报告用韩语撰写；`docs/` 保持英文。

## 模型

仓库中不包含权重，也不指定任何读图模型。

| 内容 | 来源 | 用途 |
|---|---|---|
| 读图模型 | 平台模型网关的 `picture-reader` 智能体 | see、read 以及 watch 的画面 |
| Whisper | `faster-whisper` `large-v3`（CTranslate2 int8），下载到节点的 Hugging Face 缓存 | 视频中的语音 |

各模型遵循各自的许可证，本仓库代码采用 MIT 许可。

## 结构

| Folder | Holds |
|---|---|
| `crates/` | Rust 工作区：`client`（类型与 HTTP 客户端）和 `server`（路由、存储、链、`bmo-eye` 二进制，以及写出 OpenAPI 文档的模块，由其 `openapi` 示例打印） |
| `docs/` | 文档索引、API 及由其生成的 OpenAPI 文档、各模式及其链、引擎、计划、文件夹读取流程，以及三个工具条目 `eye/see`、`eye/read` 和 `eye/watch` |
| `scripts/` | 把文件夹中的文档读成 Markdown 的脚本及其术语和措辞文件，以及语音节点运行的语音识别脚本 |
| `src/` | 仓库自身的包，不含代码，只包含横跨各 crate 的测试 |
| `tests/` | 针对替身模型网关走查路由的测试、读取构成一次查看（look）的媒体的测试，以及让保存的 OpenAPI 文档与代码输出保持一致的测试 |
| `deploy/` | 部署时重启并监视的用户单元 |

根目录下有 Cargo 工作区、工具宿主的清单 `tool.toml` 及其条目引用的 schema（按宿主要求放在其旁边）、testbed 的
`testbed.toml`、`install.toml`（在新机器上安装本单元所需的内容），以及 `CLAUDE.md`。
