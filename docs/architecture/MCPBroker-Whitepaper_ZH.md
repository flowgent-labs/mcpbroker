# MCPBroker 架构规范

| 元数据 | 内容 |
| --- | --- |
| 状态 | Draft |
| 版本 | 0.1.0 |
| 更新日期 | 2026-12-23 |
| 类型 | Architecture / Interface Specification |
| 范围 | MCP 工具执行、虚拟服务生命周期、部署与跨网络 relay |
| 对照版本 | [English](MCPBroker-Whitepaper.md) |

目录 · [Abstract（摘要）](#abstract) · [Motivation（动机）](#motivation) · [Specification（规范）](#specification) · [Rationale（设计理由）](#rationale) · [Backwards Compatibility（向后兼容）](#backwards-compatibility) · [Reference Implementation（参考实现）](#reference-implementation) · [Security Considerations（安全考虑）](#security-considerations) · [Test Cases（符合性验收）](#test-cases) · [References（参考资料）](#references)

<a id="abstract"></a>
## 摘要

MCPBroker 为业务 HTTP API 提供虚拟 MCP 服务。控制面将 OpenAPI 2 或 3 操作转换为版本化 manifest，并协调工作负载。数据面通过 MCP Streamable HTTP 提供原生工具与声明式虚拟工具。可选 relay 将沙箱连接到经批准的宿主机命令和命名 MCP 上游。

<a id="motivation"></a>
## 动机

团队将多个内部 API 暴露给 Agent 时，需要独立升级 MCP 协议处理。每个集成各自生成服务时，协议或流水线变更会触发每项集成的重新构建和发布。

同类虚拟服务可来自开发者的本地 manifest、经评审的 SQL migration，或获批的 Kubernetes 资源。运维需要追踪每个实例的归属、正在服务的修订版本和客户端可访问的端点。

部分诊断命令和 MCP 上游只在 Agent 沙箱之外的宿主机可用。请求需要跨过这一边界，可执行程序及允许的参数仍由宿主机控制。

<a id="specification"></a>
## 规范

### 1. 规范用语、角色与运行模式

MUST、MUST NOT、SHOULD、SHOULD NOT 和 MAY 在使用全大写时具有 BCP 14 定义的规范含义。代码标识、配置键和 URI 在中英文版本中保持一致。[RFC 2119](https://www.rfc-editor.org/rfc/rfc2119) · [RFC 8174](https://www.rfc-editor.org/rfc/rfc8174)

| 术语 | 职责 |
| --- | --- |
| VirtualMCPServer | 声明实例身份、原生和虚拟工具、上游与部署模式的资源。 |
| 控制面 | 管理 API 持久化并协调资源。Kubernetes Controller 将观测到的资源变更提交给管理 API。 |
| 数据面 | 每个 Broker 实例加载一份 manifest，对客户端提供 MCP 端点并执行工具。 |
| Relay | Proxy 与宿主机 Server 通过可插拔 transport 交换请求、结果和产物引用。 |

清单目录导入和管理 API 提供两种创建入口。直接运行的 Broker 可以用 SQLite 和清单目录。管理 API 创建并协调受管工作负载，可在管理入口启用 OIDC。Host、Docker 和 K8S-Envoy 由资源的 `spec.deployment` 选择，受 `broker.deploy.allowed_modes` 限定。

### 2. 拓扑与运行流

<a id="runtime-flow"></a>
#### 2.1 运行时流

![Agent 通过可选的 Envoy 入口访问 Broker，由 Broker 分派原生工具与虚拟工具](assets/mcpbroker-logical-architecture.svg)

Agent 可经 Envoy 或直连 Broker。启用 `broker.auth.oidc` 后，MCP 入口校验 bearer token。原生工具查询进程内的 OpenAPI 路由表，将参数绑定到路径、查询、请求头或请求体，再发往配置的上游。虚拟工具通过 `http` 直接访问命名上游，通过 `call` 复用原生工具，通过 `command` 委托 relay 执行白名单命令。上游可独立配置 OIDC 凭据。

图中的 Cloud、DevSecOps 与业务服务是上游分组示例。

Broker 实施实例并发上限和请求超时，流水线 HTTP 节点可配置重试。Memory 或 Redis 缓存 OIDC Discovery 与 JWKS。

<a id="kubernetes-deployment"></a>
#### 2.2 Kubernetes 部署视图

![Controller 监听 VirtualMCPServer 资源，API 为每个实例部署一组 Broker Pod](assets/mcpbroker-physical-architecture.svg)

Controller 监听 `VirtualMCPServer` 资源并将期望配置提交到 API。Kubernetes deployer 为每个实例创建一组 Deployment 和 Service，启用 Envoy 时再创建一条独立 HTTPRoute。Host 和 Docker 共用同一管理 API 和 manifest，由各自的 deployer 启动实例。

### 3. 组件与协议

#### 3.1 控制面

API 支持列表与详情、预览 OpenAPI 导入、创建和删除。Web 向导和 CLI 共用管理 API，API 也接受完整的 YAML 或 JSON manifest。`vms_servers` 保存版本化 manifest 和生命周期状态。在线创建先保留名称，随后调度 workload，收到就绪结果后记录状态和端点。删除先领取生命周期状态，再清理基础设施。清理失败可重试。API 启动时继续未完成的创建、删除，并重建原来处于就绪状态的 Host 子进程。每组工作负载资源由一个控制面管理。

#### 3.2 数据面

Broker 通过 `--manifest` 加载清单，或通过 `--name` 从目录库读取资源。实例身份取自资源的 `metadata.name`。Broker 校验工具注册表并应用清单中的可选认证与性能设置，再启动 `/mcp` 端点。

端点处理 JSON-RPC 初始化、通知、ping、`tools/list` 和 `tools/call`。工具调用独立于会话存储。POST 返回 JSON。对于已获准访问且 Origin 合规的客户端，GET 返回 HTTP 405。初始化支持 `2024-11-05`、`2025-03-26`、`2025-06-18` 和 `2025-11-25` 四个 MCP 协议版本。

`spec.nativeTools` 按组将 OpenAPI 2 或 3 Schema 绑定到命名 HTTP 后端。Schema 来自组内的 `openapi_path` 或后端关联配置。省略数组时，Broker 尝试使用 `backends.default` 的 Schema。导入器合并路径和操作级参数并解析内部引用，外部引用应预先打包。工具名由 operationId 转换为 1 至 64 字符的 ASCII snake_case，转换后重名会中止导入。公开规则匹配转换后的名称，隐藏工具仍可由流水线 `call` 节点调用。

| 节点 | 行为 |
| --- | --- |
| `call` | 解析参数后调用原生工具。按配置或自动探测解析首个文本结果中的 JSON。 |
| `proxy` | 将 `vars` 映射为指定上游 MCP 工具的参数，返回 `content` 和 `structuredContent` 供后续节点选取。 |
| `http` | 调用 `spec.backend` 指定的 HTTP 后端并输出 `{body, headers}`。可通过 `spec.middleware` 引用连接池与重试策略。 |
| `jq` | 使用 `from` 和命名变量求值。零个、一个、多个结果分别对应 null、单值、数组。 |
| `foreach` | 在并发限制内运行隔离的子流水线，有序模式保留输入顺序，忽略 null 输出。 |
| `emit` / `return` | 结束子流水线或主流水线。主流水线结果按 MCP 文本内容返回。 |
| `command` | 解析参数与可选的 Base64 stdin。经 Relay 执行命令时，向命名后端发送 MCP `tools/call`。 |

引用可以读取 `$input`、先前节点输出或 foreach 当前项。顶层 `require` 沿用源执行器的非空与字段检查规则。

#### 3.3 Relay 与 transport

`RelayTransport` 提供请求发送、交付轮询和写回确认。`relayer.transport.type: FILE` 通过文件队列 provider 发现工作区并确认已持久化的 JSON-RPC 记录。`CONNECT` 传输通过 HTTP 监听器接收 JSON-RPC 和 CONNECT。两种模式共用后端分发逻辑。[传输接口](../../src/relay/src/transport/mod.rs) · [Direct 实现](../../src/relay/src/transport/direct.rs)

Relay Server 每跳从 `relayer.backends` 解析一段 MCP 命名空间。`kind: relay` 指向下一跳 proxy，`kind: upstream` 指向 MCP 服务，`kind: command` 选择宿主机执行。Relay 按 Internet-Draft 的前缀方案，使用 `__` 分隔 `params.name` 中的路由命名空间。Broker 的 proxy 和 command 节点可用 `via` 添加中继跳点。 [Agent-Tool Proxy Modes §8.2](https://datatracker.ietf.org/doc/html/draft-gaikwad-agent-proxy-modes-00#section-8.2)

MCP 的 proxy 和 command 节点通过 `spec.backend` 选择目标。上游的 `endpoint` 声明目标 URL，`transport: local` 表示直连，也可引用 `relay-bridge` 等中继后端。文件队列传递带命名空间的标准 `tools/call`，例如 `clickhouse-mcp__run_query`。Bridge 原样传递请求，Relay Server 在 `relayer.backends` 中按命名空间查找目标和访问凭据。本地命令按 manifest 的权限执行，远程命令还须通过 Relay Server 的执行策略。

Relay 后端默认使用 `relay_protocol: FILE` 走文件队列。启用 `relay_protocol: CONNECT` 时，由目标后端的 `endpoint` 指定 HTTPS 地址。每个 CONNECT proxy 使用配置指定的下一跳，最后一个 server 仅接受后端表中登记的 HTTPS 主机和端口。Broker 使用目标后端的 TLS 和认证配置发起隧道内的请求。

`FileQueueTransport` 使用 `requests.jsonl`、`responses.jsonl` 及各自的持久化字节 offset。Mailbox 模式兼容现行 MCP Relay 的 `app.log` / `app.out`、自动共享密钥和认证记录格式。Reader 只消费完整记录。Server 发布响应后提交请求 offset。运行中的 worker 可以对同一交付重试提交。发布和 checkpoint 之间崩溃可能重放命令，生命周期工具应考虑至少一次语义。

Proxy 匹配数字或字符串 JSON-RPC ID。通知无需等待响应。Server 依据 `params.name` 的首段命名空间选择后端，按项目与路由维护会话，支持上游 JSON 或 SSE 响应。Host runner 将参数作为独立 argv 传入批准的程序。Inline 和 file 模式限制 stdout、stderr 和共享产物的大小。File 模式可用 `output.stream: stdout` 生成不混入 stderr 的二进制产物。

### 4. 工作负载部署

`BrokerDeployer` 为通过校验的 manifest 启动和停止 workload。三种实现均启动同一个 `mcpbroker broker` 角色，注入配置与 manifest。

| 模式 | 创建资源 | 服务端点 |
| --- | --- | --- |
| Host | 命名子进程与实例配置文件 | OS 分配的环回端口 |
| Docker | 通过 Docker Engine 启动的命名容器 | 发布端口或 Docker 网络容器名 |
| K8S-Envoy | Namespace 内的 Secret、Deployment 和 Service，配置 Envoy 时再创建独立 HTTPRoute | 集群内 Service 的 `/mcp`，或 Gateway 的 `/mcp/<vms-name>` |

工作负载名称采用 `mcpbroker-<vms-name>`。Pod 标签采用 `app.kubernetes.io/name=mcpbroker`、`mcpbroker/virtual-server=<vms-name>`。带前缀的名称超过 63 字符时，Service 使用确定性短名，Deployment 和 HTTPRoute 保留完整工作负载名。[部署指南](../../deploy/README.md)

### 5. 配置与资源模型

| 根段 | 职责 |
| --- | --- |
| `server` | API 与 Broker 各自的 HTTP 监听、消息限制、超时、信任代理、线程和并发，以及共享 TLS。 |
| `mgmt` | 管理监听、健康检查、Prometheus 指标与 OTLP 链路 |
| `logging` | 日志过滤与结构化输出 |
| `cache` | Memory 或 Redis Cluster，缓存 OIDC discovery 和 JWKS |
| `storage` | SQLite 或 PostgreSQL 及各自连接设置 |
| `broker` | 清单目录、启动导入、共用的 `protocol.namespace_separator`、认证、产物与工作负载策略。 |
| `relayer` | 传输设置及 Bridge 和 Server 角色配置。 |

框架段沿用 AuthGuard 的配置层次。API 和 broker 分别使用 `server.api.bind` 和 `server.broker.bind`。数据库和缓存通过各自的 `provider` 选择实现。SQLite 默认采用 `/opt/mcpbroker/.sqlite/mcpbroker.db`。各子系统通过 `secret_ref` 读取同名环境变量，Helm 将角色凭据包挂载到 `/var/secret/mcpbroker/env`。[部署配置](../../deploy/README.md#framework-configuration)

虚拟服务资源使用 `apiVersion: mcpbroker.io/v1`、`kind: VirtualMCPServer`、`metadata` 和 `spec`。说明写在 `metadata.annotations["mcpbroker.io/description"]`，现有 manifest 的 `spec.description` 可继续读取。目录、管理 API 和 Kubernetes 使用同一资源形态。入库时只保留声明式内容，`resourceVersion`、`status` 等由 Kubernetes 管理的字段留在集群。[HTTPBin manifest](../../etc/manifests/mcpserver/httpbin.v1.virtualmcpserver.yaml)

[应用侧 JSON Schema](../../etc/manifests/schema/virtualmcpserver.v1.schema.json) 描述资源文档。[可安装的 Kubernetes CRD](../../deploy/helm/mcpbroker/crds/virtualmcpservers.mcpbroker.io.yaml) 本身属于 `apiextensions.k8s.io/v1`，内嵌 Kubernetes 使用的结构化 OpenAPI Schema，与应用侧 JSON Schema 共用 manifest 字段约定。CRD 提供 `mcpbroker.io/v1` 资源与 `status` 子资源。`v1.schema.json` 是 schema 文件的版本命名，资源协议版本由 `apiVersion` 决定。工具输入 Schema 和流水线中的任意 JSON 按需保留，工具引用和节点语义由应用层校验。[Kubernetes CRD 结构化 Schema](https://kubernetes.io/docs/tasks/extend-kubernetes/custom-resources/custom-resource-definitions/)

<a id="5-三种声明式创建和修改方式"></a>
<a id="declarative-resource-inputs"></a>
### 6. 三种声明式创建和修改方式

| 方式 | 权威来源 | 实现机制 |
| --- | --- | --- |
| Migration DML | 通过变更评审的 `migration/{postgres,sqlite}/<yyyyMMddTHHmmss+zone>/init.dml.sql` | DML 将完整资源写入 `vms_servers.desired_manifest`，将 `desired_owner` 设为 `migration`。API 启动后及定期从数据库协调 workload。更新时递增 `desired_generation`，将 `desired_manifest` 设为 SQL `NULL` 表示删除。 |
| 启动目录导入 | `broker.manifests_dir` 下经评审的 YAML 或 JSON，默认 `etc/manifests/mcpserver` | 开启 `broker.import_manifests_on_start` 后，API 和使用目录库的 Broker 校验并导入清单目录或文件。目录库有多个实例时使用 `--name` 选择。直接使用 `--manifest` 时，本地 Broker 也会解析声明中的 OpenAPI 分组并保存结果。 |
| Kubernetes GitOps | Git 中审批后的命名空间内 `VirtualMCPServer`，由 Helm、kubectl 或 GitOps 同步器应用 | `mcpbroker controller` watch 资源，向管理 API 提交 namespace、UID、generation 和 manifest。API 持久化期望状态、校验部署策略并调用选定 deployer。Controller 回写 `status.observedGeneration`、Ready 条件与 endpoint。删除时 finalizer 等待 workload 清理。 |

现有 Web 向导和 CLI 继续通过管理 API 创建在线实例。每个名字只有一个管理来源，应用拒绝跨来源覆盖。Kubernetes 所有权由 namespace 与 UID 共同确定，API 拒绝过期 generation。声明式配置发生变化时，API 以同名替换 workload。`vms_servers` 对每个实例保留一行，在同一行独立记录期望状态和已应用配置，以便恢复中断的替换。所有业务表和迁移账本均使用 UUIDv7 主键。自然键采用二进制索引，字符列均有显式长度限制。虚拟工具目录保留命名空间和工具名，支持不同命名空间下的同名工具。替换期间服务可能短暂不可用。

已应用快照在同一条 `vms_servers` 记录内保存后端、解析后的原生工具及虚拟工具。SQLite 与 PostgreSQL 使用相同的快照格式。Broker 将快照加载到内存工具注册表，受管副本接收已解析的快照。清单未变时复用已保存的快照。替换 OpenAPI 文件时同步更新清单或其版本注解。管理 API 在自己的 manifest 目录内解析受管资源的 OpenAPI 路径。

控制台通过 `vms_backends`、`vms_native_tools` 和 `vms_virtual_tools` 查询已应用工具目录。API 在写入已应用快照时同步这些投影。更新控制台管理的资源会创建新的期望 generation，替换工作负载就绪后才记录已应用 generation。Local 和 GitOps 资源仍由各自来源管理。手动停止控制台资源会暂停自动协调，直至操作员重新启动。

部署实例和主要生命周期事件保存在 `dep_instances` 和 `dep_events`。Relay 节点可向管理 API 注册并定期上报心跳，由控制面判定离线。内部告警和管理审计独立持久化。Prometheus 保留运行指标，Jaeger 保留 OTLP spans，管理 API 按需聚合查询。

迁移脚本按带时区的时间戳排序并在构建时内嵌。每个版本的 DDL、DML 和 checksum 记录在同一事务中提交。SQLite 使用立即写事务，PostgreSQL 使用事务级 advisory lock。新变更追加新版本。[迁移加载器](../../src/common/build.rs) · [迁移执行器](../../src/common/src/storage/migration.rs)

每组工作负载由一个 API 控制面管理，每个 controller 只 watch 配置的命名空间。[GitOps 部署与 DML 示例](../../deploy/README.md) · [Kubernetes finalizer](https://kubernetes.io/docs/concepts/overview/working-with-objects/finalizers/)

<a id="observability"></a>
### 7. 可观测性

Prometheus 从 API、Controller、Relay Bridge、Relay Server 和 Broker 工作负载的可选管理端口采集指标。Grafana 按基础设施工作负载展示 Linux 进程 CPU、常驻内存和采集可用性。虚拟服务面板展示副本负载、工具调用吞吐量、滚动成功率分位数，以及通过跨副本直方图计算的调用延迟 p50、p90 和 p99。启用 OpenTelemetry 后，API 和受管 Broker 通过 OTLP/gRPC 向 Jaeger 或配置的 Collector 导出链路。结构化日志记录 HTTP 请求、部署失败、relay offset 错误和命令退出状态。Host 模式将实例日志与渲染后的配置放在同一个工作负载目录。[Grafana 仪表盘](../../deploy/apm/grafana/mcpbroker-overview.json) · [Helm 观测配置](../../deploy/helm/mcpbroker/README.md#observability)

<a id="rationale"></a>
## Rationale（设计理由）

运行时加载 manifest 让各项 API 集成共用协议与流水线实现。导入器掌握 OpenAPI 参数映射，Broker 掌握工具可见性与执行语义。流水线可以通过 `call` 复用隐藏的原生工具，公开接口由各实例声明。

控制面把期望状态和已应用状态分别记录，支持失败后继续协调，并将 SQL migration、启动目录和 Kubernetes 资源纳入同一归属规则。单实例、单 manifest 的运行边界使 OpenAPI 路由、凭据引用和并发上限可按服务独立设置。

Relay 把传输交付确认留在 transport 接口。文件队列适用于能共享挂载目录的网络边界，发布响应后提交 offset 保留可恢复性，代价是崩溃窗口可能触发重放。

<a id="backwards-compatibility"></a>
## Backwards Compatibility（向后兼容）

命令步骤使用 `spec.backend` 选择命名后端。已有 manifest 中的旧键 `target` 仍可读取，序列化时统一写成 `backend`。旧的命令步骤 `mode` 仍可读取，执行方式由命令后端决定。旧 manifest 中的全局命令 Relay 地址迁到命名 command 后端，再由每个命令步骤用 `spec.backend` 引用。

由 MCPFather 迁移时，导入后的操作描述和流水线进入同一份 `VirtualMCPServer` manifest。依赖既有客户端契约的集成应保留原工具名、参数 Schema 和返回字段，并按源实现回归场景核对行为。

应用继续读取旧 manifest 的 `spec.description`，并优先使用 `metadata.annotations["mcpbroker.io/description"]`。部署可通过 `storage.sqlite.url` 指定 SQLite 路径。从早期开发版迁移到合并后的初始化版本时，需要使用新数据库。

文件 relay 支持既有 `app.log` / `app.out` 命名和记录格式。现有 Kubernetes 集群中的 CRD 需要按发行版本显式更新。应用 JSON Schema 与 CRD 的共享字段按同一资源版本维护。[CRD 更新](../../deploy/helm/mcpbroker/README.md#render-and-update)

<a id="reference-implementation"></a>
## Reference Implementation（参考实现）

### Workspace 与资源协调

Rust workspace 包含六个 crate。`cmd` 组装二进制，`api` 负责控制面和部署，`broker` 负责 MCP 执行，`relay` 负责传输与宿主机命令，`controller` 监听 Kubernetes 资源，`common` 提供共享模型和存储。[Workspace 配置](../../Cargo.toml)

| 核心代码与结构体 | 职责 |
| --- | --- |
| [`Manifest` 和 `Metadata`](../../src/common/src/model/manifest.rs) | 资源对象、应用层校验及 Kubernetes metadata 归一化。 |
| [`DesiredResource`](../../src/common/src/storage/desired.rs) 与 [`VirtualServerRecord`](../../src/common/src/storage/virtual_server.rs) | 期望配置与所有权、已应用配置与工作负载状态。 |
| [目录导入器](../../src/common/src/storage/local.rs) | API 和本地 broker 共用的事务导入。 |
| [控制面协调器](../../src/api/src/handler/reconcile.rs) | 按实例串行 apply 与 cleanup，通过 `BrokerDeployer` 处理所有部署方式。 |
| [Controller watcher](../../src/controller/src/reconcile.rs)、[管理 API 客户端](../../src/controller/src/api.rs)、[状态写入器](../../src/controller/src/status.rs) | 监听 Kubernetes 变更、处理 finalizer、调用管理 API 并回写 CR 状态。 |

### 源项目迁移映射

MCPFather 先把 OpenAPI 转成工具描述，再为每个业务应用生成一个 Go 工程，将共用 HTTP 客户端、MCP 服务、OIDC 与流水线嵌入生成物。转换器将工具命名和输入 Schema 转换与请求、响应模板分开。SonarQube 用例依赖上游选择、稳定工具名，以及流水线调用隐藏原生工具的能力。MCPBroker 将这些职责映射到 manifest、共享导入器和 Rust 运行时。[MCPFather 文档](https://github.com/flowgent-labs/mcpfather) · [SonarQube 验证](https://github.com/flowgent-labs/mcpfather/blob/main/use-cases/E2E-Sonarqube-VirtualTools.md)

MCP Relay 以两个 Go 二进制分别运行沙箱 HTTP proxy 和 host executor。每个项目独立扫描、匹配 JSON-RPC ID，在发布响应后提交 offset，并把命令输出放进共享目录。每个命名 MCP 上游可保持单独会话。Rust 实现通过 transport 的交付确认接口，将队列提交顺序封装在传输层。[MCP Relay 中文白皮书](https://github.com/flowgent-labs/mcp-relay/blob/main/docs/architecture/MCP-Relay-Whitepaper_ZH.md)

| 源模块 | Rust 模块 | 迁移边界 |
| --- | --- | --- |
| MCPFather `pkg/converter` 和客户端模板 | [OpenAPI 导入器](../../src/common/src/openapi/mod.rs)、[HTTP 客户端](../../src/broker/src/upstream/client.rs) | 从 OpenAPI 生成数据描述，在运行时绑定上游请求。 |
| MCPFather `pkg/generator/mcpvirtual/{engine,node,pipeline}` | [Manifest 模型](../../src/common/src/model/manifest.rs)、[流水线执行器](../../src/broker/src/pipeline/engine.rs) | 使用 Tokio 和 jaq 运行，保留每次调用的上下文及终止节点语义。 |
| MCP Relay `pkg/queue/` 和 `pkg/relay/rpc.go` | [文件队列](../../src/relay/src/transport/file_queue/mod.rs)、[JSON-RPC 模型](../../src/common/src/model/rpc.rs) | 保留完整记录读取、加密记录兼容、数字 ID 匹配和持久化 offset。 |
| MCP Relay `pkg/{proxy,server}` | [Relay Bridge](../../src/relay/src/bridge.rs)、[宿主机 Server](../../src/relay/src/server.rs) 和 [命令执行器](../../src/relay/src/command/runner.rs) | 保留 proxy 与 host 分界，通过 transport 接口承载往返。 |

### 当前实现范围

当前 Broker 通过 JSON POST 返回 MCP 响应，共享工作区承载 relay 产物。启用签名下载时，Broker 通过 MCP 端点提供限时产物链接。共享工具路由缓存和出站熔断仍属于规划能力。现有 `cache` 后端承载 OIDC 元数据，原生工具路由由各 Broker 进程加载。

<a id="security-considerations"></a>
## Security Considerations（安全考虑）

前端 OIDC 校验签名、issuer、audience、有效期与可选 scope。经验证的客户端声明可显式转发，上游 HTTP 客户端独立获取客户端凭证 token。Online 导入只允许配置中批准的上游主机。非环回浏览器访问需要把控制台 Origin 加入 `broker.allowed_origins`。AuthGuard remote 由运维配置。

共享队列和宿主机运行账号受操作系统权限限制。Mailbox 通过显式共享密钥或宿主机生成的 mailbox 密钥保护队列记录。当前格式使用 AES-CBC 与 HMAC 认证，仍可读取同密钥的旧 AES-GCM 记录。原 Broker 文件队列保留旧的兼容行为。产物按挂载目录的文件权限控制。

Settings 风格命令权限按 deny、ask、allow 顺序求值。Host 端校验程序、参数、受控环境变量和支持的文件读取参数。旧 `rules` 策略校验批准的可执行文件和完整参数模式。`*` 仅匹配单个 argv 中长度受限的标识符。写操作需要单独的 `allow_write` 开关。工具描述和 MCP annotations 向客户端表达操作意图，权限由 relay 与宿主机运行账号执行。

<a id="test-cases"></a>
## Test Cases（符合性验收）

| 验证范围 | 已登记的用例 |
| --- | --- |
| Manifest 契约 | 校验主配置、应用 JSON Schema、示例 manifest 以及 CRD 的资源组、类型和版本。[Rust 契约测试](../../src/common/tests/contracts.rs) |
| 金融运维故障排查 | 验证十个 MCP 服务、OpenAPI 导入、OIDC、流水线聚合、加密队列命令、签名产物、Flink 写权限及 Kubernetes 资源生命周期。[场景清单](../../use-cases/autonomy-operations/verifier/scenarios.json) |
| Native 文件传输 | 通过 API 创建 Host Broker，验证二进制上传和下载、签名链接复用、大小限制以及按 backend 关闭会话透传。[场景 29](../../use-cases/autonomy-operations/verifier/virtualmcpserver/s29_native_file_transfer.py) |
| Broker 可观测性 | 验证管理端口的存活与就绪检查，以及 Prometheus 请求计数、错误计数和在途请求指标。[场景 30](../../use-cases/autonomy-operations/verifier/otel/s30_broker_metrics.py) |
| Grafana 看板 | 注册两个虚拟服务，经 Relay 产生成功与失败调用，核对 Prometheus 精确计数，并通过 Playwright 校验看板曲线。[场景 32](../../use-cases/autonomy-operations/verifier/otel/s32_grafana.py) |
| Docker 工作负载生命周期 | 通过 API 创建 Docker Broker，校验容器入口和所有权标签，调用工具并验证容器已删除。[场景 31](../../use-cases/autonomy-operations/verifier/infra/s31_docker_lifecycle.py) |

GCP 和 Flink 用例参考 MCPFather 的 Cloud Logging 和 Flink 示例。Flink 用例为 mock 可执行程序启用写操作，并校验传给 stdin 的 manifest 的命名空间和资源类型。

执行方式与依赖见 [E2E 用例与源代码回归](../../use-cases/README.md)。

<a id="references"></a>
## References（参考资料）

- [Ethereum EIP-1](https://eips.ethereum.org/EIPS/eip-1)
- [MCP Streamable HTTP](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)
- [JSON-RPC 2.0](https://www.jsonrpc.org/specification)
- [OpenAPI 规范](https://spec.openapis.org/oas/v3.0.3)
- [OIDC Core](https://openid.net/specs/openid-connect-core-1_0.html)
- [Gateway API HTTP 路由](https://gateway-api.sigs.k8s.io/guides/http-routing/)
- [Module Federation 契约](../../web/README.md)

<a id="copyright"></a>
## Copyright（版权）

本文档遵循仓库的 [Apache License 2.0](../../LICENSE)。
