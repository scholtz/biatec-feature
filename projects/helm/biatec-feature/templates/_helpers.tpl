{{- define "name" -}}
{{- if contains .Chart.Name .Release.Name -}}
{{- .Release.Name | trunc 45 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name .Chart.Name | trunc 45 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{/* Not empty with a control plane. Values that an upgrade takes over from a version without the
     setting (--reuse-values) have one. */}}
{{- define "controlPlane" -}}
{{- if or (not (hasKey .Values.controlPlane "enabled")) .Values.controlPlane.enabled }}true{{ end -}}
{{- end -}}

{{/* Resources of the edge. Next to a control plane the name ends in -edge. Alone in a release it
     is what the chart biatec-feature-edge made of the release name, so that its installations
     keep their names. */}}
{{- define "edgeName" -}}
{{- if .Values.edge.fullnameOverride -}}
{{- .Values.edge.fullnameOverride -}}
{{- else if include "controlPlane" . -}}
{{- printf "%s-edge" (include "name" .) -}}
{{- else if contains "biatec-feature-edge" .Release.Name -}}
{{- .Release.Name | trunc 45 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-biatec-feature-edge" .Release.Name | trunc 45 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{/* Call with (dict "root" $ "component" "name"), and "name" where it is not that of the chart */}}
{{- define "selector" -}}
app.kubernetes.io/name: {{ .name | default .root.Chart.Name }}
app.kubernetes.io/instance: {{ .root.Release.Name }}
app.kubernetes.io/component: {{ .component }}
{{- end -}}

{{- define "labels" -}}
{{ include "selector" . }}
app.kubernetes.io/version: {{ .root.Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .root.Release.Service }}
helm.sh/chart: {{ .root.Chart.Name }}-{{ .root.Chart.Version }}
{{- end -}}

{{/* A digest wins over the tag, so that stages run identical images. */}}
{{- define "image" -}}
{{- $image := .root.Values.image -}}
{{- $repository := printf "%s/%s" $image.registry .component -}}
{{- $digest := index ($image.digests | default dict) .component -}}
{{- if $digest -}}
{{ $repository }}@{{ $digest }}
{{- else -}}
{{ $repository }}:{{ $image.tag | default .root.Chart.AppVersion }}
{{- end -}}
{{- end -}}

{{- define "podSecurity" -}}
runAsNonRoot: true
runAsUser: {{ .user }}
runAsGroup: {{ .user }}
fsGroup: {{ .user }}
seccompProfile: { type: RuntimeDefault }
{{- end -}}

{{- define "containerSecurity" -}}
allowPrivilegeEscalation: false
readOnlyRootFilesystem: true
capabilities: { drop: [ALL] }
{{- end -}}

{{/* Replicas on different nodes and zones where the cluster has them. */}}
{{- define "spread" -}}
{{- range $key := list "kubernetes.io/hostname" "topology.kubernetes.io/zone" }}
- maxSkew: 1
  topologyKey: {{ $key }}
  whenUnsatisfiable: ScheduleAnyway
  labelSelector:
    matchLabels: {{- include "selector" $ | nindent 6 }}
{{- end }}
{{- end -}}
