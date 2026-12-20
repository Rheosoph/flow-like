{{/* vim: set filetype=mustache: */}}

{{/*
Expand the name of the chart.
*/}}
{{- define "flow-like.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "flow-like.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Create chart name and version as used by the chart label.
*/}}
{{- define "flow-like.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Common labels
*/}}
{{- define "flow-like.labels" -}}
helm.sh/chart: {{ include "flow-like.chart" . }}
{{ include "flow-like.selectorLabels" . }}
{{- if .Chart.AppVersion }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
{{- end }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
Selector labels
*/}}
{{- define "flow-like.selectorLabels" -}}
app.kubernetes.io/name: {{ include "flow-like.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{/*
API Service labels
*/}}
{{- define "flow-like.api.labels" -}}
{{ include "flow-like.labels" . }}
app.kubernetes.io/component: api
{{- end }}

{{/*
API Service selector labels
*/}}
{{- define "flow-like.api.selectorLabels" -}}
{{ include "flow-like.selectorLabels" . }}
app.kubernetes.io/component: api
{{- end }}

{{/*
Web Service labels
*/}}
{{- define "flow-like.web.labels" -}}
{{ include "flow-like.labels" . }}
app.kubernetes.io/component: web
{{- end }}

{{/*
Web Service selector labels
*/}}
{{- define "flow-like.web.selectorLabels" -}}
{{ include "flow-like.selectorLabels" . }}
app.kubernetes.io/component: web
{{- end }}

{{/*
Executor labels
*/}}
{{- define "flow-like.executor.labels" -}}
{{ include "flow-like.labels" . }}
app.kubernetes.io/component: executor
{{- end }}

{{/*
Compiler labels
*/}}
{{- define "flow-like.compiler.labels" -}}
{{ include "flow-like.labels" . }}
app.kubernetes.io/component: compiler
{{- end }}

{{/*
Query service labels
*/}}
{{- define "flow-like.query.labels" -}}
{{ include "flow-like.labels" . }}
app.kubernetes.io/component: query
{{- end }}

{{/*
Signaling labels
*/}}
{{- define "flow-like.signaling.labels" -}}
{{ include "flow-like.labels" . }}
app.kubernetes.io/component: signaling
{{- end }}

{{/*
Create the name of the service account to use
*/}}
{{- define "flow-like.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "flow-like.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{/*
Backend JWT secret name
*/}}
{{- define "flow-like.jwtSecretName" -}}
{{- if (ne (default "" .Values.jwt.existingSecret) "") -}}
{{- .Values.jwt.existingSecret -}}
{{- else -}}
{{- printf "%s-api-keys" (include "flow-like.fullname" .) -}}
{{- end -}}
{{- end }}

{{/*
Redis secret name. An existing secret is used only when authentication is
enabled; otherwise the chart-managed secret carries the unauthenticated URL.
*/}}
{{- define "flow-like.redisSecretName" -}}
{{- if not .Values.redis.enabled -}}
{{- required "redis.externalExistingSecret with REDIS_URL is required when redis.enabled=false" .Values.redis.externalExistingSecret -}}
{{- else if .Values.redis.auth.existingSecret -}}
{{- .Values.redis.auth.existingSecret -}}
{{- else -}}
{{- printf "%s-redis" (include "flow-like.fullname" .) -}}
{{- end -}}
{{- end }}

{{/*
Database mode: internal (CockroachDB) or external
*/}}
{{- define "flow-like.databaseMode" -}}
{{- $t := (default "internal" .Values.database.type | lower) -}}
{{- if or (eq $t "internal") (eq $t "external") -}}
{{- $t -}}
{{- else -}}
internal
{{- end -}}
{{- end }}

{{/*
Database secret name
*/}}
{{- define "flow-like.databaseSecretName" -}}
{{- if eq (include "flow-like.databaseMode" .) "internal" -}}
{{- required "database.apiExistingSecret is required; run scripts/setup-config.py" .Values.database.apiExistingSecret -}}
{{- else -}}
{{- if (ne (default "" .Values.database.external.existingSecret) "") -}}
{{- .Values.database.external.existingSecret -}}
{{- else -}}
{{- printf "%s-db-external" (include "flow-like.fullname" .) -}}
{{- end -}}
{{- end -}}
{{- end }}

{{/*
Database host
*/}}
{{- define "flow-like.databaseHost" -}}
{{- if eq (include "flow-like.databaseMode" .) "internal" -}}
{{- printf "%s-cockroachdb-public" (include "flow-like.fullname" .) -}}
{{- else -}}
{{- .Values.database.external.host -}}
{{- end -}}
{{- end }}

{{/*
Whether to use CockroachDB native schema (no postgres mirror needed)
*/}}
{{- define "flow-like.useCockroachSchema" -}}
{{- if eq (include "flow-like.databaseMode" .) "internal" -}}
true
{{- else -}}
false
{{- end -}}
{{- end }}

{{/*
Get the Redis URL
*/}}
{{- define "flow-like.redisUrl" -}}
{{- if .Values.redis.auth.enabled }}
{{- printf "redis://:%s@%s-redis-master:6379" .Values.redis.auth.password (include "flow-like.fullname" .) }}
{{- else }}
{{- printf "redis://%s-redis-master:6379" (include "flow-like.fullname" .) }}
{{- end }}
{{- end }}

{{/*
Storage secret name - based on provider
*/}}
{{- define "flow-like.storageSecretName" -}}
{{- $provider := default "s3" .Values.storage.provider -}}
{{- if eq $provider "aws" -}}
  {{- if (ne (default "" .Values.storage.aws.existingSecret) "") -}}
    {{- .Values.storage.aws.existingSecret -}}
  {{- else -}}
    {{- printf "%s-storage" (include "flow-like.fullname" .) -}}
  {{- end -}}
{{- else if eq $provider "azure" -}}
  {{- if (ne (default "" .Values.storage.azure.existingSecret) "") -}}
    {{- .Values.storage.azure.existingSecret -}}
  {{- else -}}
    {{- printf "%s-storage" (include "flow-like.fullname" .) -}}
  {{- end -}}
{{- else if eq $provider "gcp" -}}
  {{- if (ne (default "" .Values.storage.gcp.existingSecret) "") -}}
    {{- .Values.storage.gcp.existingSecret -}}
  {{- else -}}
    {{- printf "%s-storage" (include "flow-like.fullname" .) -}}
  {{- end -}}
{{- else if eq $provider "r2" -}}
  {{- if (ne (default "" .Values.storage.r2.existingSecret) "") -}}
    {{- .Values.storage.r2.existingSecret -}}
  {{- else -}}
    {{- printf "%s-storage" (include "flow-like.fullname" .) -}}
  {{- end -}}
{{- else -}}
  {{- if (ne (default "" .Values.storage.s3.existingSecret) "") -}}
    {{- .Values.storage.s3.existingSecret -}}
  {{- else -}}
    {{- printf "%s-storage" (include "flow-like.fullname" .) -}}
  {{- end -}}
{{- end -}}
{{- end }}
{{- define "flow-like.migrationJobName" -}}
{{- printf "%s-db-migrate-%s" (include "flow-like.fullname" . | trunc 40 | trimSuffix "-") (include "flow-like.migrationJobSpec" . | sha256sum | trunc 10) -}}
{{- end -}}

{{- define "flow-like.redisEnv" -}}
- name: REDIS_URL
  valueFrom:
    secretKeyRef:
      name: {{ include "flow-like.redisSecretName" . }}
      key: REDIS_URL
{{- end -}}

{{- define "flow-like.lockedStorageEnv" -}}
- name: LOCKED_BUCKET
  value: {{ .Values.lockedStorage.bucket | quote }}
- name: LOCKED_BUCKET_ENFORCEMENT
  value: {{ .Values.lockedStorage.enforcement | quote }}
- name: LOCKED_BUCKET_LOCK_MODE
  value: {{ .Values.lockedStorage.lockMode | quote }}
- name: LOCKED_BUCKET_RETENTION_DAYS
  value: {{ .Values.lockedStorage.retentionDays | int64 | quote }}
{{- end -}}

{{- define "flow-like.executionSecretName" -}}
{{- default (printf "%s-execution" (include "flow-like.fullname" .)) .Values.execution.existingSecret -}}
{{- end -}}

{{- define "flow-like.apiSecretName" -}}
{{- required "api.existingSecret is required; run scripts/setup-config.py" .Values.api.existingSecret -}}
{{- end -}}

{{- define "flow-like.objectStoreInternalEndpoint" -}}
{{- if .Values.rustfs.enabled -}}
{{- printf "http://%s-object-gateway.%s.svc.cluster.local:9000" (include "flow-like.fullname" .) .Release.Namespace -}}
{{- else -}}
{{- default .Values.storage.s3.endpoint .Values.storage.s3.internalEndpoint -}}
{{- end -}}
{{- end -}}

{{- define "flow-like.objectStorePublicEndpoint" -}}
{{- if .Values.storage.s3.publicEndpoint -}}
{{- .Values.storage.s3.publicEndpoint -}}
{{- else if .Values.rustfs.enabled -}}
{{- include "flow-like.objectStoreInternalEndpoint" . -}}
{{- else -}}
{{- required "storage.s3.publicEndpoint or endpoint is required" .Values.storage.s3.endpoint -}}
{{- end -}}
{{- end -}}

{{- define "flow-like.objectStoreStsEndpoint" -}}
{{- if .Values.rustfs.enabled -}}
{{- printf "http://%s-rustfs:9000" (include "flow-like.fullname" .) -}}
{{- else -}}
{{- required "storage.s3.stsEndpoint is required for prefix-scoped temporary credentials" .Values.storage.s3.stsEndpoint -}}
{{- end -}}
{{- end -}}

{{- define "flow-like.objectStoreInitJobName" -}}
{{- printf "%s-object-init-%s" (include "flow-like.fullname" . | trunc 40 | trimSuffix "-") (include "flow-like.objectStoreInitJobSpec" . | sha256sum | trunc 10) -}}
{{- end -}}

{{- define "flow-like.containerSecurityContext" -}}
runAsNonRoot: true
runAsUser: 1000
runAsGroup: 1000
readOnlyRootFilesystem: true
allowPrivilegeEscalation: false
capabilities:
  drop: [ALL]
seccompProfile:
  type: RuntimeDefault
{{- end -}}

{{- define "flow-like.compilerStorageHosts" -}}
{{- $hosts := .Values.compiler.allowedStorageHosts -}}
{{- if eq .Values.storage.provider "s3" -}}
{{- $hosts = append $hosts (include "flow-like.objectStorePublicEndpoint" .) -}}
{{- end -}}
{{- if .Values.rustfs.enabled -}}
{{- $hosts = append $hosts (include "flow-like.objectStoreInternalEndpoint" .) -}}
{{- end -}}
{{- required "compiler.allowedStorageHosts must contain storage origins" ($hosts | uniq | join ",") -}}
{{- end -}}

{{/*
Image reference for one first-party image map. A digest pins the exact
manifest and wins over the tag; the registry prefix is applied to both forms.
*/}}
{{- define "flow-like.image" -}}
{{- $digest := default "" .image.digest -}}
{{- $reference := printf "%s%s" (default "" .global.imageRegistry) .image.repository -}}
{{- if $digest -}}
{{- if not (regexMatch "^sha256:[a-f0-9]{64}$" $digest) -}}{{- fail (printf "image digest for %s must be sha256:<64 hex characters>" .image.repository) -}}{{- end -}}
{{- printf "%s@%s" $reference $digest -}}
{{- else -}}
{{- printf "%s:%s" $reference (required (printf "image tag or digest is required for %s" .image.repository) (toString (default "" .image.tag))) -}}
{{- end -}}
{{- end -}}

{{/*
Comma-joined global.imagePullSecrets names for controllers that create Pods.
*/}}
{{- define "flow-like.imagePullSecretNames" -}}
{{- $names := list -}}
{{- range .Values.global.imagePullSecrets -}}{{- $names = append $names .name -}}{{- end -}}
{{- join "," $names -}}
{{- end -}}

{{- define "flow-like.ingressAnnotations" -}}
{{- $annotations := mergeOverwrite (dict "nginx.ingress.kubernetes.io/proxy-read-timeout" "3660" "nginx.ingress.kubernetes.io/proxy-send-timeout" "3660" "nginx.ingress.kubernetes.io/proxy-buffering" "off" "nginx.ingress.kubernetes.io/proxy-buffer-size" "16k" "nginx.ingress.kubernetes.io/proxy-next-upstream" "off" "nginx.ingress.kubernetes.io/enable-access-log" "false") .Values.ingress.annotations -}}
{{- toYaml $annotations -}}
{{- end -}}

{{- define "flow-like.executionTierTargets" -}}
{{- $targets := dict -}}
{{- range $tier, $class := .Values.executionManager.tiers -}}
{{- $_ := set $targets $tier (printf "http://%s-execution-manager-%s:9000" (include "flow-like.fullname" $) $tier) -}}
{{- end -}}
{{- $targets | toJson -}}
{{- end }}
