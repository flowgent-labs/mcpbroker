import type { Locale } from './contract'

const zh = {
  Dashboard: '仪表盘', 'MCP Servers': 'MCP 服务', Profile: '个人设置', 'Access management': '访问控制', Management: '管理控制台',
  Language: '语言', Theme: '皮肤', Light: '浅色', Dark: '深色', System: '跟随系统',
  Create: '创建', 'Create MCP server': '创建 MCP 服务', 'Search by name': '按名称搜索',
  Name: '名称', Description: '描述', Deployment: '部署模式', Status: '状态', Endpoint: '端点', Actions: '操作',
  Delete: '删除', Cancel: '取消', 'No MCP servers found': '没有符合条件的 MCP 服务',
  'Virtual MCP servers': '虚拟 MCP 服务', Running: '运行中', 'Native tools': '原生工具', 'Virtual tools': '虚拟工具',
  'Basic information': '基础信息', 'Native tools setup': '原生工具配置', 'Deployment mode': '部署运行模式',
  Authentication: '认证配置', Performance: '性能配置', 'Inherit settings': '继承设置', Disabled: '关闭', Enabled: '启用',
  'OIDC discovery URL': 'OIDC Discovery URL', Audience: '受众', 'Read timeout (s)': '读取超时（秒）',
  'Write timeout (s)': '写入超时（秒）', 'Idle timeout (s)': '空闲超时（秒）', 'Concurrency limit': '并发上限',
  'OpenAPI schema': 'OpenAPI Schema', 'Upload YAML or JSON': '上传 YAML 或 JSON',
  'Upstream URL override': '覆盖上游地址', 'Preview manifest': '预览 manifest', 'Review manifest': '确认 manifest',
  'Host process': '宿主机进程', 'Docker container': 'Docker 容器', 'Kubernetes with Envoy Gateway': 'Kubernetes 与 Envoy Gateway',
  'Paste OpenAPI 2 or 3 YAML / JSON': '粘贴 OpenAPI 2 或 3 YAML / JSON',
  Next: '下一步', Back: '上一步', 'Creating workload…': '正在启动工作负载…', 'Loading…': '加载中…',
  Refresh: '刷新', 'Sign in': '登录', 'Sign out': '退出登录', 'AuthGuard is unavailable': '无法加载 AuthGuard',
  'AuthGuard remote is not configured': '尚未配置 AuthGuard remote', 'Delete MCP server?': '删除 MCP 服务？',
  'Delete workload': '删除工作负载', imported: '已导入', provisioning: '启动中', ready: '运行中',
  failed: '启动失败', deleting: '删除中', delete_failed: '删除失败',
  'Virtual MCP Servers': '虚拟 MCP 服务', 'Native Tools': '原生工具', 'Virtual Tools': '虚拟工具',
  Backends: '后端', Deployments: '部署', Workloads: '工作负载', 'Deploy History': '部署历史', Relay: '中继',
  Transports: '传输通道', 'Queue Monitor': '队列监控', 'Relay Nodes': '中继节点', Observability: '可观测性',
  Traces: '调用链', Metrics: '指标', Alerts: '告警',
  'Running workloads': '运行中的工作负载', 'Requests · last hour': '过去一小时请求量',
  'Tool errors': '工具错误率', 'Tool latency p95': '工具延迟 P95', 'Relay queue depth': '中继队列深度',
}

export const t = (locale: Locale, message: string) => locale === 'zh_CN' ? (zh[message as keyof typeof zh] ?? message) : message
