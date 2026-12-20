CREATE TABLE "AppRealtimePolicy" (
    "appId" TEXT PRIMARY KEY,
    "revision" TEXT NOT NULL,
    "policy" TEXT NOT NULL
);

CREATE TABLE "AppRealtimeUsage" (
    "appId" TEXT NOT NULL,
    "scope" TEXT NOT NULL,
    "minute" BIGINT NOT NULL,
    "units" BIGINT NOT NULL,
    CONSTRAINT "AppRealtimeUsage_pkey" PRIMARY KEY ("appId", "scope")
);

CREATE TABLE "AppRealtimeMessage" (
    "appId" TEXT NOT NULL,
    "channel" TEXT NOT NULL,
    "userId" TEXT NOT NULL,
    "slot" BIGINT NOT NULL,
    "sequence" BIGINT NOT NULL,
    "expiresAt" BIGINT NOT NULL,
    "message" TEXT NOT NULL,
    CONSTRAINT "AppRealtimeMessage_pkey" PRIMARY KEY ("appId", "channel", "userId", "slot")
);

CREATE INDEX ASYNC "AppRealtimeMessage_appId_channel_userId_sequence_idx" ON "AppRealtimeMessage"("appId", "channel", "userId", "sequence");
CREATE INDEX ASYNC "AppRealtimeMessage_expiresAt_idx" ON "AppRealtimeMessage"("expiresAt");
CREATE INDEX ASYNC "AppRealtimeMessage_userId_idx" ON "AppRealtimeMessage"("userId");
