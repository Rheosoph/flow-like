-- Add Bot.avatarLook to avoid per-request S3 HeadObject checks on bot avatars.
ALTER TABLE "Bot" ADD COLUMN "avatarLook" TEXT;

-- Add composite indexes for execution run sweeping/listing, retention pruning, and stale package sweeps.
CREATE INDEX "ExecutionRun_appId_createdAt_idx" ON "ExecutionRun"("appId", "createdAt");
CREATE INDEX "ExecutionRun_status_updatedAt_id_idx" ON "ExecutionRun"("status", "updatedAt", "id");
DROP INDEX "ExecutionRun_status_idx";
CREATE INDEX "ExecutionRun_expiresAt_id_idx" ON "ExecutionRun"("expiresAt", "id");
DROP INDEX "ExecutionRun_expiresAt_idx";
CREATE INDEX "AppPackage_stale_appId_idx" ON "AppPackage"("stale", "appId");
DROP INDEX "AppPackage_appId_idx";
CREATE INDEX "ComputeAttempt_startedAt_id_idx" ON "ComputeAttempt"("startedAt", "id");
CREATE INDEX "CloudDispatchIntent_state_expiresAt_idx" ON "CloudDispatchIntent"("state", "expiresAt");

-- Drop redundant indexes prefix-covered by existing unique or composite indexes.
DROP INDEX "JoinQueue_userId_appId_idx";
DROP INDEX "AppAnalyticsDaily_appId_idx";
DROP INDEX "AppAnalyticsDaily_appId_date_idx";
DROP INDEX "AppSalesDaily_appId_idx";
DROP INDEX "AppSalesDaily_appId_date_idx";
DROP INDEX "Meta_appId_idx";
