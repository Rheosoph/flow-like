{{/* Job specs are hashed into the Job names: an upgrade that leaves a spec unchanged keeps its
completed Job, so pods that wait on it keep their spec. Delete a failed Job to rerun it. */}}
{{- define "flow-like.migrationJobSpec" }}
  backoffLimit: {{ .Values.database.migration.backoffLimit | default 5 }}
  template:
    metadata:
      labels:
        {{- include "flow-like.selectorLabels" . | nindent 8 }}
        app.kubernetes.io/component: db-migration
    spec:
      restartPolicy: Never
      automountServiceAccountToken: false
      {{- with .Values.global.imagePullSecrets }}
      imagePullSecrets:
        {{- toYaml . | nindent 8 }}
      {{- end }}
      containers:
        - name: migrate
          image: {{ include "flow-like.image" (dict "image" .Values.database.migration.image "global" .Values.global) | quote }}
          imagePullPolicy: {{ .Values.database.migration.image.pullPolicy | default "Always" }}
          command: ["/usr/local/bin/run-migration.sh"]
          env:
            - name: DATABASE_PROVIDER
              value: {{ if eq (include "flow-like.databaseMode" .) "internal" }}"cockroachdb"{{ else }}{{ default "postgresql" .Values.database.external.provider | quote }}{{ end }}
            - name: DATABASE_URL
              valueFrom:
                secretKeyRef:
                  name: {{ required "database.migration.existingSecret is required" .Values.database.migration.existingSecret }}
                  key: DATABASE_URL
            - name: API_DATABASE_URL
              valueFrom:
                secretKeyRef:
                  name: {{ include "flow-like.databaseSecretName" . }}
                  key: DATABASE_URL
            - name: AUDIT_DATABASE_URL
              valueFrom:
                secretKeyRef:
                  name: {{ required "audit.database.existingSecret is required" .Values.audit.database.existingSecret }}
                  key: DATABASE_URL
          {{- if .Values.database.caSecret }}
          volumeMounts:
            - name: database-ca
              mountPath: /etc/database
              readOnly: true
          {{- end }}
          {{- with .Values.database.migration.resources }}
          resources:
            {{- toYaml . | nindent 12 }}
          {{- end }}
      {{- if .Values.database.caSecret }}
      volumes:
        - name: database-ca
          secret:
            secretName: {{ .Values.database.caSecret | quote }}
            items:
              - {key: ca.crt, path: ca.crt}
      {{- end }}
{{- end }}

{{- define "flow-like.objectStoreInitJobSpec" }}
  backoffLimit: 3
  activeDeadlineSeconds: 900
  template:
    metadata:
      labels:
        {{- include "flow-like.selectorLabels" . | nindent 8 }}
        app.kubernetes.io/component: object-store-init
    spec:
      restartPolicy: Never
      automountServiceAccountToken: false
      {{- with .Values.global.imagePullSecrets }}
      imagePullSecrets:
        {{- toYaml . | nindent 8 }}
      {{- end }}
      containers:
        - name: initialize
          image: {{ include "flow-like.image" (dict "image" .Values.rustfs.bootstrap.image "global" .Values.global) | quote }}
          imagePullPolicy: {{ .Values.rustfs.bootstrap.image.pullPolicy }}
          envFrom:
            - secretRef: {name: {{ .Values.rustfs.existingSecret }}}
            - secretRef: {name: {{ include "flow-like.storageSecretName" . }}}
          env:
            - name: S3_INTERNAL_ENDPOINT
              value: {{ include "flow-like.objectStoreStsEndpoint" . | quote }}
            - name: AWS_REGION
              value: {{ .Values.storage.s3.region | quote }}
            - name: META_BUCKET
              value: {{ .Values.storage.s3.metaBucket | quote }}
            - name: CONTENT_BUCKET
              value: {{ .Values.storage.s3.contentBucket | quote }}
            - name: LOG_BUCKET
              value: {{ .Values.storage.s3.logBucket | quote }}
            - name: S3_CORS_ALLOWED_ORIGINS
              value: {{ .Values.api.corsAllowedOrigins | join "," | quote }}
            {{- if .Values.audit.bucket }}
            - name: AUDIT_BUCKET
              value: {{ .Values.audit.bucket | quote }}
            - name: AUDIT_BUCKET_ACCESS_KEY_ID
              valueFrom:
                secretKeyRef:
                  name: {{ .Values.audit.bucketSecret | quote }}
                  key: AUDIT_BUCKET_ACCESS_KEY_ID
            - name: AUDIT_BUCKET_SECRET_ACCESS_KEY
              valueFrom:
                secretKeyRef:
                  name: {{ .Values.audit.bucketSecret | quote }}
                  key: AUDIT_BUCKET_SECRET_ACCESS_KEY
            - name: AUDIT_BUCKET_LOCK_MODE
              value: {{ .Values.audit.lockMode | quote }}
            - name: AUDIT_BUCKET_RETENTION_YEARS
              value: {{ .Values.audit.retentionYears | quote }}
            {{- end }}
            {{- if .Values.lockedStorage.bucket }}
            {{- include "flow-like.lockedStorageEnv" . | nindent 12 }}
            {{- end }}
          securityContext:
            runAsNonRoot: true
            runAsUser: 65532
            readOnlyRootFilesystem: true
            allowPrivilegeEscalation: false
            capabilities: {drop: [ALL]}
            seccompProfile: {type: RuntimeDefault}
          resources:
            {{- toYaml .Values.rustfs.bootstrap.resources | nindent 12 }}
{{- end }}
