{{- define "mcpbroker.gatewayTLSSecret" -}}
{{ default (printf "%s-gateway-tls" (include "mcpbroker.fullname" .)) .Values.gateway.tls.secretName }}
{{- end }}
{{- define "mcpbroker.issuerName" -}}
{{ printf "%s-issuer" (include "mcpbroker.fullname" .) }}
{{- end }}
