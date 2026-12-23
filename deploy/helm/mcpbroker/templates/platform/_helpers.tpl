{{- define "mcpbroker.config" -}}
{{- $cfg := deepCopy .Values.mcpbroker.config -}}
{{- $server := get $cfg "server" | default dict -}}
{{- $api := get $server "api" | default dict -}}
{{- $_ := set $api "bind" (printf "0.0.0.0:%v" .Values.mcpbroker.api.port) -}}
{{- $_ := set $server "api" $api -}}
{{- $broker := get $cfg "broker" | default dict -}}
{{- $deploy := get $broker "deploy" | default dict -}}
{{- $_ := set $deploy "namespace" .Release.Namespace -}}
{{- $_ := set $deploy "image" (include "mcpbroker.image" .) -}}
{{- if .Values.gateway.enabled -}}
{{- $_ := set $deploy "gateway_name" (include "mcpbroker.gatewayName" .) -}}
{{- $_ := set $deploy "gateway_namespace" (include "mcpbroker.gatewayNamespace" .) -}}
{{- $_ := set $deploy "gateway_hostname" .Values.gateway.hostname -}}
{{- $_ := set $deploy "gateway_section_name" .Values.gateway.listener -}}
{{- $_ := set $deploy "gateway_scheme" (ternary "https" "http" .Values.gateway.tls.enabled) -}}
{{- if .Values.gateway.publicPort -}}
{{- $_ := set $deploy "gateway_port" .Values.gateway.publicPort -}}
{{- end -}}
{{- end -}}
{{- $_ := set $broker "deploy" $deploy -}}
{{- $controller := get $broker "controller" | default dict -}}
{{- $_ := set $controller "namespace" .Release.Namespace -}}
{{- $tls := get $server "tls" | default dict -}}
{{- $apiScheme := ternary "https" "http" (not (empty (get $tls "certificate_base64"))) -}}
{{- if not (get $controller "api_url") -}}
{{- $_ := set $controller "api_url" (printf "%s://%s-api:%v" $apiScheme (include "mcpbroker.fullname" .) .Values.mcpbroker.api.port) -}}
{{- end -}}
{{- if .Values.secrets.controller.existingSecret -}}
{{- $_ := set $controller "api_token_file" "/var/run/secrets/mcp-broker-controller/api-token" -}}
{{- else if and (include "mcpbroker.roleSecretName" (dict "root" . "role" "controller")) (not (or (get $controller "api_token_file") (get $controller "api_token_env"))) -}}
{{- $auth := get $broker "auth" | default dict -}}
{{- $oidc := get $auth "oidc" | default dict -}}
{{- if get $oidc "enabled" -}}
{{- $_ := set $controller "api_token_env" .Values.secrets.controller.tokenKey -}}
{{- end -}}
{{- end -}}
{{- $_ := set $broker "controller" $controller -}}
{{- $_ := set $cfg "server" $server -}}
{{- $_ := set $cfg "broker" $broker -}}
{{- if .Values.secrets.workload.existingSecret -}}
{{- $secret := get $cfg "secret" | default dict -}}
{{- $k8s := get $secret "kubernetes" | default dict -}}
{{- $_ := set $k8s "workload_env_secret" .Values.secrets.workload.existingSecret -}}
{{- $_ := set $secret "kubernetes" $k8s -}}
{{- $_ := set $cfg "secret" $secret -}}
{{- end -}}
{{- $mgmt := get $cfg "mgmt" | default dict -}}
{{- $otel := get $mgmt "otel" | default dict -}}
{{- if and .Values.jaeger.enabled (get $otel "enabled") (empty (get $otel "endpoint")) -}}
{{- $_ := set $otel "endpoint" (printf "http://%s-jaeger:4317" (include "mcpbroker.fullname" .)) -}}
{{- $_ := set $mgmt "otel" $otel -}}
{{- $_ := set $cfg "mgmt" $mgmt -}}
{{- end -}}
{{- $sections := list "server" "mgmt" "logging" "cache" "storage" "secret" "broker" "relayer" -}}
{{- range $section := keys $cfg -}}
{{- if not (has $section $sections) -}}
{{- fail (printf "unknown MCPBroker configuration section %q" $section) -}}
{{- end -}}
{{- end -}}
{{- range $section := $sections -}}
{{- if hasKey $cfg $section -}}
{{- printf "%s\n" (toYaml (dict $section (get $cfg $section))) -}}
{{- end -}}
{{- end -}}
{{- end }}

{{- define "mcpbroker.configChecksum" -}}
{{ include "mcpbroker.config" . | sha256sum }}
{{- end }}
{{- define "mcpbroker.podSecurityContext" -}}
runAsNonRoot: true
runAsUser: 65532
runAsGroup: 65532
fsGroup: 65532
seccompProfile:
  type: RuntimeDefault
{{- end }}
{{- define "mcpbroker.containerSecurityContext" -}}
allowPrivilegeEscalation: false
capabilities:
  drop: [ALL]
{{- end }}
{{- define "mcpbroker.kubernetesEnabled" -}}
{{- if has "k8s_envoy" .Values.mcpbroker.config.broker.deploy.allowed_modes }}true{{ end -}}
{{- end }}

{{- define "mcpbroker.secretsProvider" -}}
{{- default "kubernetes" .Values.secrets.provider -}}
{{- end -}}

{{- define "mcpbroker.roleSecretName" -}}
{{- $provider := include "mcpbroker.secretsProvider" .root -}}
{{- index (index .root.Values.secrets $provider) (printf "%sSecretName" .role) | default "" -}}
{{- end -}}

{{- define "mcpbroker.roleSecretClassName" -}}
{{- printf "%s-env" (include "mcpbroker.roleName" .) -}}
{{- end -}}

{{- define "mcpbroker.secretCSIProvider" -}}
{{- $provider := include "mcpbroker.secretsProvider" . -}}
{{- if eq $provider "gcp" -}}
{{- .Values.secrets.gcp.providerName -}}
{{- else if eq $provider "alicloud" -}}
alibabacloud
{{- else -}}
{{- $provider -}}
{{- end -}}
{{- end -}}

{{- define "mcpbroker.roleEnvFile" -}}
{{- if eq (include "mcpbroker.secretsProvider" .root) "vault" -}}
/vault/secrets/env
{{- else -}}
/run/secret/mcpbroker/env
{{- end -}}
{{- end -}}

{{- define "mcpbroker.roleBundleMount" -}}
{{- if ne (include "mcpbroker.secretsProvider" .root) "vault" -}}
- name: credential-source
  mountPath: /run/secret/mcpbroker
  readOnly: true
{{- end -}}
{{- end -}}

{{- define "mcpbroker.roleBundleVolume" -}}
{{- $provider := include "mcpbroker.secretsProvider" .root -}}
{{- if eq $provider "kubernetes" -}}
- name: credential-source
  secret:
    secretName: {{ include "mcpbroker.roleSecretName" . | quote }}
    defaultMode: 0440
    items:
      - {key: env, path: env}
{{- else if ne $provider "vault" -}}
- name: credential-source
  csi:
    driver: {{ ternary "secrets-store-gke.csi.k8s.io" "secrets-store.csi.k8s.io" (eq (include "mcpbroker.secretCSIProvider" .root) "gke") }}
    readOnly: true
    volumeAttributes:
      secretProviderClass: {{ include "mcpbroker.roleSecretClassName" . }}
{{- end -}}
{{- end -}}

{{- define "mcpbroker.vaultAnnotations" -}}
{{- $settings := .root.Values.secrets.vault -}}
{{- $path := include "mcpbroker.roleSecretName" . -}}
{{- $version := index $settings (printf "%sKvVersion" .role) | toString -}}
vault.hashicorp.com/agent-inject: "true"
vault.hashicorp.com/agent-inject-containers: {{ .container | quote }}
vault.hashicorp.com/agent-pre-populate-only: "true"
vault.hashicorp.com/agent-run-as-user: "65532"
vault.hashicorp.com/agent-run-as-group: "65532"
vault.hashicorp.com/role: {{ required (printf "secrets.vault.%sRole is required" .role) (index $settings (printf "%sRole" .role)) | quote }}
vault.hashicorp.com/agent-inject-secret-env: {{ $path | quote }}
vault.hashicorp.com/agent-inject-template-env: {{ printf "{{- with secret %q -}}{{ %s }}{{- end -}}" $path (ternary ".Data.env" ".Data.data.env" (eq $version "1")) | quote }}
vault.hashicorp.com/agent-inject-perms-env: "0400"
{{- end -}}
