# 发布清单 {#release-manifest}

本页是 Gugu 0.1.0 首次生产发布的核对清单，供阶段 79 发布门禁核验。它记录发布计划，不是验收报告或下载列表。

## 版本 {#version}

`gugu --version` 输出固定四行：`gugu <semver> (commit <hash> <date>)`、`host:`、`unicode:`、`llvm:`。未在构建时提供的提交哈希或日期显示为 `unknown`。`host:` 标识编译器的宿主，不是发行平台列表。

- 工具链语义版本 `0.1.0`（workspace crate 统一版本）。
- Unicode 数据版本 `18.0.0`（编码、大小写映射与 case fold 共用此版本，见 [工具链与命令行](../spec/toolchain-cli.md)）。
- `llvm: not-used`：Gugu 使用内置后端生成目标镜像，不调用系统 LLVM、汇编器或链接器。这一项不描述[从源码构建编译器](../guide/getting-started.md)的工具要求，也不表示生成的程序没有动态库依赖。

## CompilerIdentity {#compiler-identity}

编译器构建身份是所有 action key 与 artifact 指纹的输入段，由六段组成：

```text
gugu-compiler-0.1.0 unicode-18.0.0 unicode-tables-normalization-<表版本>
segmentation-<表版本> runtime-artifact-schema-7 core-revision-1
```

规范化与分段表版本取自依赖 crate 的实际表版本（不必等于 Unicode 目标版本），`runtime-artifact-schema` 对应 `GUGURT01` artifact schema，`core-revision` 对应编译器核心 GBC schema。任何一段变化都会使既有缓存与镜像指纹失效，升级依赖必须带来新身份（机制见 [单态化与缓存](../internals/monomorphization-cache.md)）。

## Runtime tuning profile {#runtime-tuning}

镜像运行时可调参数全部经由 `GUGU_RUNTIME_*` 环境变量声明，取值域、默认值与语义在[运行时配置](runtime-config.md)登记；本清单不重复定义。发布基线 profile：不改设任何变量即默认 profile（并行度=可用核、GC 堆目标 100%、内存软上限关闭、协程逻辑栈 1GiB、trace 与诊断默认）。

## 迁移说明 {#migration}

0.1.0 按首个生产版本规划，不涉及从早期正式版本迁移。`runtime-artifact-schema` 或 `core-revision` 变化时，失效处理由缓存指纹与镜像验证负责，见[包、依赖与构建模型](../spec/packages-builds.md)。

## 发布产物清单 {#artifacts}

下表只列 0.1.0 计划核对的产物。编译器接受的 `--target` 以 [ABI 与兼容性矩阵](abi-compat.md) 为准。某个目标能生成镜像、通过目标机测试、提供可下载的工具链，是三件不同的事。实际发布的版本和附件以 [GitHub Releases](https://github.com/juzi5201314/gugu/releases) 为准。

| 产物 | 位置/形式 | 说明 |
| ---- | --------- | ---- |
| `gugu` CLI | 单静态可执行 | 全部子命令，无外部工具链依赖 |
| 目标镜像 | `target/<target>/` | 本清单计划核对 `x86_64-linux`（ELF64）与 `x86_64-windows`（PE32+） |
| `GUGURT01` runtime artifact | 编译输入闭包 | schema v7，含 source manifest 与 prebuilt 段 |
| action cache | `--cache-dir` 内容寻址 | `actions/v1`，见[包与构建](../guide/package-build.md) |
| 规范/教程/参考文档 | mdBook `target/book/` | `docs/src` 构建产物，不随工具链分发 |
| 锁文件 `gugu.lock` | 工作区根目录 | 记录解析版本、来源、依赖边和 registry package 的 checksum |
