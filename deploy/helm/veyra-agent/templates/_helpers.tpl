{{- define "agent.user" -}}
system:serviceaccount:{{ .Release.Namespace }}:veyra-agent
{{- end }}
{{- define "agent.image" -}}
{{- if not (regexMatch "^sha256:[a-f0-9]{64}$" .Values.image.digest) }}{{ fail "image.digest must be a sha256 digest" }}{{ end -}}
{{ required "image.repository is required" .Values.image.repository }}@{{ .Values.image.digest }}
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
