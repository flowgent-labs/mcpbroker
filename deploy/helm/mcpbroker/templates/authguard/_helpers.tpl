{{- define "mcpbroker.authguardHost" -}}
{{- default .Values.gateway.hostname .Values.web.route.hostname -}}
{{- end -}}

{{- define "mcpbroker.authguardOrigin" -}}
{{- $port := int (default 443 .Values.gateway.publicPort) -}}
{{- $suffix := ternary "" (printf ":%d" $port) (eq $port 443) -}}
{{- printf "https://%s%s" (include "mcpbroker.authguardHost" .) $suffix -}}
{{- end -}}

{{- define "mcpbroker.authguardBackend" -}}
{{- $root := .root -}}
{{- $role := .role -}}
{{- $integration := $root.Values.authguard.integration -}}
{{- if $root.Values.authguard.server.enabled -}}
{{- $child := index $root.Subcharts "authguard" "Subcharts" "server" -}}
{{- $service := (index $root.Values.authguard.server.authguard $role).service -}}
{{- $port := ternary $service.apiPort $service.port (eq $role "authz") -}}
{{- $name := include "authguard.fullname" $child -}}
{{- if ne $role "authz" -}}
{{- $name = printf "%s-%s" $name $role -}}
{{- end -}}
{{- dict "name" $name "namespace" $root.Release.Namespace "port" $port | toYaml -}}
{{- else -}}
{{- $backend := index $integration.services $role -}}
{{- dict "name" (required (printf "authguard.integration.services.%s.name is required" $role) $backend.name)
          "namespace" (required (printf "authguard.integration.services.%s.namespace is required" $role) $backend.namespace)
          "port" $backend.port | toYaml -}}
{{- end -}}
{{- end -}}

{{- define "mcpbroker.authguardManagementURL" -}}
{{- $settings := (.Values.authguard.integration).management -}}
{{- if $settings.endpoint -}}
{{- $settings.endpoint -}}
{{- else if .Values.authguard.server.enabled -}}
{{- $child := index .Subcharts "authguard" "Subcharts" "server" -}}
{{- printf "https://%s.%s.svc:%v/api" (include "authguard.fullname" $child) .Release.Namespace .Values.authguard.server.authguard.authz.service.apiPort -}}
{{- else -}}
{{- fail "authguard.integration.management.endpoint is required for an existing AuthGuard installation" -}}
{{- end -}}
{{- end -}}
