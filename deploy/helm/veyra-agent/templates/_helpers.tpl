{{- define "agent.user" -}}
system:serviceaccount:{{ .Release.Namespace }}:veyra-agent
{{- end }}
{{- define "agent.image" -}}
{{ required "image.repository is required" .Values.image.repository }}@{{ required "image.digest is required" .Values.image.digest }}
{{- end }}
{{- define "agent.labels" -}}
app.kubernetes.io/name: veyra-agent
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}
