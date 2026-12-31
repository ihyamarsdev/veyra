{{- /* One namespace for previews, the same whether the chart or the provisioner makes it.
Takes root, name, peers and provisioned. The binding is last: with it the agent begins to see the namespace. */}}
{{- define "agent.slot" }}
---
apiVersion: v1
kind: Namespace
metadata:
  name: {{ .name }}
  labels:
    veyra.dev/preview-pool: "true"
    pod-security.kubernetes.io/enforce: restricted
    {{- if .provisioned }}
    veyra.dev/provisioned: "true"
    {{- else }}
  annotations:
    # Removing a namespace is a decision of its own, not a side effect of a sync.
    argocd.argoproj.io/sync-options: Prune=false,Delete=false
    helm.sh/resource-policy: keep
    {{- end }}
---
apiVersion: v1
kind: ServiceAccount
metadata:
  name: preview
  namespace: {{ .name }}
automountServiceAccountToken: false
---
apiVersion: v1
kind: ResourceQuota
metadata:
  name: veyra
  namespace: {{ .name }}
spec:
  hard:
    {{- range $k, $v := .root.Values.pool.quota }}
    {{ $k }}: {{ $v | quote }}
    {{- end }}
    services.loadbalancers: "0"
    services.nodeports: "0"
---
apiVersion: v1
kind: LimitRange
metadata:
  name: veyra
  namespace: {{ .name }}
spec:
  limits:
    - type: Container
      default: {{ toJson .root.Values.pool.containerDefaults.limits }}
      defaultRequest: {{ toJson .root.Values.pool.containerDefaults.requests }}
---
# In place before the first pod. Selecting every pod for both directions makes everything
# not listed below blocked.
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: veyra
  namespace: {{ .name }}
spec:
  podSelector: {}
  policyTypes: [Ingress, Egress]
  ingress:
    - from: [{podSelector: {}}]
    - from: {{ toJson .peers }}
  egress:
    - to: [{podSelector: {}}]
    - to:
        - namespaceSelector: {matchLabels: {kubernetes.io/metadata.name: {{ .root.Values.network.dns.namespace }}}}
          podSelector: {matchLabels: {{ toJson .root.Values.network.dns.podLabels }}}
      ports: [{protocol: UDP, port: 53}, {protocol: TCP, port: 53}]
    {{- range .root.Values.network.egressCidrs }}
    - to: [{ipBlock: {cidr: {{ . | quote }}}}]
    {{- end }}
{{- if not .provisioned }}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: Role
metadata:
  name: veyra-agent
  namespace: {{ .name }}
rules:
  {{- include "agent.slot.rules" . | nindent 2 }}
{{- end }}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: RoleBinding
metadata:
  name: veyra-agent
  namespace: {{ .name }}
roleRef: {apiGroup: rbac.authorization.k8s.io, kind: {{ ternary "ClusterRole" "Role" .provisioned }}, name: {{ ternary "veyra-agent-preview" "veyra-agent" .provisioned }}}
subjects:
  - {kind: ServiceAccount, name: veyra-agent, namespace: {{ .root.Release.Namespace }}}
{{- end }}
{{- define "agent.slot.rules" -}}
- apiGroups: [apps]
  resources: [deployments, statefulsets]
  verbs: [get, list, create, patch, delete]
- apiGroups: [batch]
  resources: [jobs]
  verbs: [get, list, create, delete]
- apiGroups: [batch]
  resources: [cronjobs]
  verbs: [get, list, create, patch, delete]
- apiGroups: [gateway.networking.k8s.io]
  resources: [httproutes]
  verbs: [get, list, create, patch, delete]
- apiGroups: [""]
  resources: [services]
  verbs: [list, create, patch, delete]
- apiGroups: [""]
  resources: [configmaps, secrets]
  verbs: [create]
# Only the preview's own, by name; the secret is read to keep its values out of logs.
- apiGroups: [""]
  resources: [configmaps, secrets]
  resourceNames: [app]
  verbs: [get, patch, delete]
- apiGroups: [""]
  resources: [pods, events]
  verbs: [list]
- apiGroups: [""]
  resources: [persistentvolumeclaims]
  verbs: [list, create, delete]
- apiGroups: [""]
  resources: [pods/log, resourcequotas]
  verbs: [get]
{{- end }}
{{- define "agent.peers" -}}
{{- $ns := dict "matchLabels" (dict "kubernetes.io/metadata.name" .Values.gateway.namespace) -}}
{{- $pods := dict "matchLabels" (dict "gateway.networking.k8s.io/gateway-name" .Values.gateway.name) -}}
{{- $peers := .Values.network.ingressPeers | default (list (dict "namespaceSelector" $ns "podSelector" $pods)) -}}
{{- if eq .Values.verification.profile "strict" -}}
{{- range $peers -}}
{{- if not (and .namespaceSelector .namespaceSelector.matchLabels (index .namespaceSelector.matchLabels "kubernetes.io/metadata.name") .podSelector .podSelector.matchLabels) -}}
{{- fail "strict ingress peers require a named namespace and gateway Pod matchLabels" -}}
{{- end -}}
{{- end -}}
{{- end -}}
{{- toJson $peers -}}
{{- end }}
