{{- define "flow-like.trustConfigMap" -}}
{{- $name := .Values.global.trustBundle.configMapName -}}
{{- if and $name (not (regexMatch "^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$" $name)) -}}
{{- fail "global.trustBundle.configMapName must be a Kubernetes DNS label" -}}
{{- end -}}
{{- $name -}}
{{- end -}}

{{- define "flow-like.trustEnv" -}}
{{- if include "flow-like.trustConfigMap" . -}}
{{- range list "SSL_CERT_FILE" "REQUESTS_CA_BUNDLE" "AWS_CA_BUNDLE" "CURL_CA_BUNDLE" }}
- name: {{ . }}
  value: /etc/flow-like/trust/ca-bundle.crt
{{- end }}
- name: NODE_EXTRA_CA_CERTS
  value: /etc/flow-like/trust/ca.crt
{{- end -}}
{{- end -}}

{{- define "flow-like.trustMount" -}}
{{- if include "flow-like.trustConfigMap" . -}}
- name: site-trust
  mountPath: /etc/flow-like/trust
  readOnly: true
{{- end -}}
{{- end -}}

{{- define "flow-like.trustVolume" -}}
{{- with include "flow-like.trustConfigMap" . -}}
- name: site-trust
  configMap:
    name: {{ . | quote }}
    items:
      - {key: ca-bundle.crt, path: ca-bundle.crt}
      - {key: ca.crt, path: ca.crt}
{{- end -}}
{{- end -}}
