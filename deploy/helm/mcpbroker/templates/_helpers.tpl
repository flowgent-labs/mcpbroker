{{- define "mcpbroker.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 38 | trimSuffix "-" -}}
{{- end }}
{{- define "mcpbroker.fullname" -}}
{{- default (printf "%s-%s" .Release.Name (include "mcpbroker.name" .)) .Values.fullnameOverride | trunc 47 | trimSuffix "-" -}}
{{- end }}
{{- define "mcpbroker.labels" -}}
app.kubernetes.io/name: {{ include "mcpbroker.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- define "mcpbroker.selector" -}}
app.kubernetes.io/name: {{ include "mcpbroker.name" .root }}
app.kubernetes.io/instance: {{ .root.Release.Name }}
app.kubernetes.io/component: {{ .role }}
{{- end }}
{{- define "mcpbroker.roleName" -}}
{{ include "mcpbroker.fullname" .root }}-{{ .role }}
{{- end }}
{{- define "mcpbroker.serviceAccountName" -}}
{{- $account := (index .root.Values.mcpbroker .role).serviceAccount -}}
{{- if $account.create -}}
{{- default (include "mcpbroker.roleName" .) $account.name -}}
{{- else -}}
{{- required "serviceAccount.name must identify an existing account when creation is disabled" $account.name -}}
{{- end -}}
{{- end }}
{{- define "mcpbroker.gatewayName" -}}
{{ default (printf "%s-gateway" (include "mcpbroker.fullname" .)) .Values.gateway.name }}
{{- end }}
{{- define "mcpbroker.gatewayNamespace" -}}
{{ default .Release.Namespace .Values.gateway.namespace }}
{{- end }}
{{- define "mcpbroker.image" -}}
{{ printf "%s:%s" .Values.mcpbroker.image.repository (default .Chart.AppVersion .Values.mcpbroker.image.tag) }}
{{- end }}
