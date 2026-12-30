{{- define "agent.user" -}}
system:serviceaccount:{{ .Release.Namespace }}:veyra-agent
{{- end }}
{{- define "agent.image" -}}
{{ required "image.repository is required" .Values.image.repository }}@{{ required "image.digest is required" .Values.image.digest }}
{{- end }}
{{- /* The four numbers of a namespace's quota that Veyra may change, as installed and at most. */}}
{{- define "agent.quota" -}}
{{- $keys := list "requests.cpu" "requests.memory" "limits.cpu" "limits.memory" }}
{{- $normal := dict }}{{ $max := dict }}
{{- range $keys }}
{{- $_ := set $normal . (required (printf "pool.quota needs %s" .) (get $.Values.pool.quota .) | toString) }}
{{- $_ := set $max . (required (printf "provisioner.maxQuota needs %s" .) (get $.Values.provisioner.maxQuota .) | toString) }}
{{- end }}
{{- dict "normal" $normal "max" $max | toJson }}
{{- end }}
{{- define "agent.labels" -}}
app.kubernetes.io/name: veyra-agent
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}
