{{- define "mcpbroker.config" -}}
{{- $cfg := deepCopy .Values.mcpbroker.config -}}
{{- $server := get $cfg "server" | default dict -}}
{{- $api := get $server "api" | default dict -}}
{{- $_ := set $api "bind" (printf "0.0.0.0:%v" .Values.mcpbroker.api.port) -}}
{{- $_ := set $server "api" $api -}}
{{- $broker := get $cfg "broker" | default dict -}}
{{- $iam := .Values.authguard.integration -}}
{{- $deploy := get $broker "deploy" | default dict -}}
{{- $kubernetes := get $deploy "kubernetes" | default dict -}}
{{- if not (get $kubernetes "image") -}}
{{- $_ := set $kubernetes "image" (include "mcpbroker.image" .) -}}
{{- end -}}
{{- if not (get $kubernetes "ingress") -}}
{{- $_ := set $kubernetes "ingress" (ternary "envoy" "none" .Values.gateway.enabled) -}}
{{- end -}}
{{- if .Values.gateway.enabled -}}
{{- $_ := set $kubernetes "gateway_name" (include "mcpbroker.gatewayName" .) -}}
{{- $_ := set $kubernetes "gateway_namespace" (include "mcpbroker.gatewayNamespace" .) -}}
{{- $_ := set $kubernetes "gateway_section_name" .Values.gateway.listener -}}
{{- if .Values.gateway.publicPort -}}
{{- $_ := set $kubernetes "gateway_port" (.Values.gateway.publicPort | int) -}}
{{- end -}}
{{- if not (get $deploy "domain") -}}
{{- $_ := set $deploy "domain" .Values.gateway.hostname -}}
{{- end -}}
{{- end -}}
{{- $_ := set $deploy "kubernetes" $kubernetes -}}
{{- $_ := set $broker "deploy" $deploy -}}
{{- $controller := get $cfg "controller" | default dict -}}
{{- $_ := set $controller "namespace" .Release.Namespace -}}
{{- $health := get $controller "health" | default dict -}}
{{- if not (get $health "bind") -}}
{{- $_ := set $health "bind" "0.0.0.0:8082" -}}
{{- end -}}
{{- $_ := set $controller "health" $health -}}
{{- $tls := get $server "tls" | default dict -}}
{{- $apiScheme := ternary "https" "http" (not (empty (coalesce (get $tls "certificate_base64") (get $tls "secret_ref")))) -}}
{{- if $iam.enabled -}}
{{- $_ := set $broker "authguard_integration" (dict "enabled" true "application_id" $iam.applicationId "browser_session" $iam.browserSession
    "management_url" (include "mcpbroker.authguardManagementURL" .) "management_secret_ref" $iam.management.secretRef
    "management_ca_secret_ref" $iam.management.caSecretRef) -}}
{{- $_ := set $controller "authguard_workload_identity" true -}}
{{- $origin := include "mcpbroker.authguardOrigin" . -}}
{{- $_ := set $controller "api_url" $origin -}}
{{- $_ := set $broker "allowed_origins" (uniq (append (get $broker "allowed_origins" | default list) $origin)) -}}
{{- if not $iam.browserSession -}}
{{- $auth := get $broker "auth" | default dict -}}
{{- $oidc := get $auth "oidc" | default dict -}}
{{- $_ := set $oidc "enabled" true -}}
{{- $_ := set $oidc "discovery_url" (printf "%s/.well-known/openid-configuration" (trimSuffix "/" $iam.issuer)) -}}
{{- $_ := set $oidc "client_id" (default $iam.applicationId $iam.clientId) -}}
{{- $_ := set $oidc "audience" $iam.applicationId -}}
{{- $_ := set $oidc "scopes" (default "openid profile api" (get $oidc "scopes")) -}}
{{- $_ := set $auth "oidc" $oidc -}}
{{- $_ := set $broker "auth" $auth -}}
{{- end -}}
{{- else -}}
{{- $_ := unset $broker "authguard_integration" -}}
{{- $_ := unset $controller "authguard_workload_identity" -}}
{{- if not (get $controller "api_url") -}}
{{- $_ := set $controller "api_url" (printf "%s://%s-api:%v" $apiScheme (include "mcpbroker.fullname" .) .Values.mcpbroker.api.port) -}}
{{- end -}}
{{- if and (include "mcpbroker.roleSecretName" (dict "root" . "role" "controller")) (not (hasKey $controller "secret_ref")) -}}
{{- $auth := get $broker "auth" | default dict -}}
{{- $oidc := get $auth "oidc" | default dict -}}
{{- if get $oidc "enabled" -}}
{{- $_ := set $controller "secret_ref" "MCP_BROKER_CONTROLLER_TOKEN" -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- $_ := set $cfg "controller" $controller -}}
{{- $_ := set $cfg "server" $server -}}
{{- $_ := set $cfg "broker" $broker -}}
{{- $mgmt := get $cfg "mgmt" | default dict -}}
{{- $otel := get $mgmt "otel" | default dict -}}
{{- if and .Values.jaeger.enabled (get $otel "enabled") (empty (get $otel "endpoint")) -}}
{{- $_ := set $otel "endpoint" (printf "http://%s-jaeger:4317" (include "mcpbroker.fullname" .)) -}}
{{- $_ := set $mgmt "otel" $otel -}}
{{- $_ := set $cfg "mgmt" $mgmt -}}
{{- end -}}
{{- $sections := list "server" "mgmt" "logging" "cache" "storage" "controller" "broker" "relayer" -}}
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
{{- if eq "kubernetes" .Values.mcpbroker.config.broker.deploy.mode }}true{{ end -}}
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

{{- define "mcpbroker.roleSecretMountPath" -}}
/var/secret/mcpbroker
{{- end -}}

{{- define "mcpbroker.roleEnvFile" -}}
{{- printf "%s/env" (include "mcpbroker.roleSecretMountPath" .) -}}
{{- end -}}

{{- define "mcpbroker.roleBundleMount" -}}
{{- if ne (include "mcpbroker.secretsProvider" .root) "vault" -}}
- name: credential-source
  mountPath: {{ include "mcpbroker.roleSecretMountPath" . }}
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
vault.hashicorp.com/secret-volume-path-env: {{ include "mcpbroker.roleSecretMountPath" . | quote }}
vault.hashicorp.com/agent-inject-file-env: "env"
vault.hashicorp.com/agent-inject-template-env: {{ printf "{{- with secret %q -}}{{ %s }}{{- end -}}" $path (ternary ".Data.env" ".Data.data.env" (eq $version "1")) | quote }}
vault.hashicorp.com/agent-inject-perms-env: "0400"
{{- end -}}
