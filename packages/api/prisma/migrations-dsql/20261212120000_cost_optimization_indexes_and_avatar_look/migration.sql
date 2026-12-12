-- Aurora DSQL migration "cost_optimization_indexes_and_avatar_look"
-- Every statement runs in its own transaction; apps/backend/aws/migration applies them one by one,
-- waits for the async index jobs and records the migration in _prisma_migrations.

ALTER TABLE "Bot" ADD COLUMN "avatarLook" TEXT;

CREATE INDEX ASYNC "ExecutionRun_appId_createdAt_idx" ON "ExecutionRun"("appId", "createdAt");
CREATE INDEX ASYNC "ExecutionRun_status_updatedAt_id_idx" ON "ExecutionRun"("status", "updatedAt", "id");
DROP INDEX "ExecutionRun_status_idx";
CREATE INDEX ASYNC "ExecutionRun_expiresAt_id_idx" ON "ExecutionRun"("expiresAt", "id");
DROP INDEX "ExecutionRun_expiresAt_idx";
CREATE INDEX ASYNC "AppPackage_stale_appId_idx" ON "AppPackage"("stale", "appId");
DROP INDEX "AppPackage_appId_idx";
CREATE INDEX ASYNC "ComputeAttempt_startedAt_id_idx" ON "ComputeAttempt"("startedAt", "id");
CREATE INDEX ASYNC "CloudDispatchIntent_state_expiresAt_idx" ON "CloudDispatchIntent"("state", "expiresAt");

DROP INDEX "JoinQueue_userId_appId_idx";
DROP INDEX "AppAnalyticsDaily_appId_idx";
DROP INDEX "AppAnalyticsDaily_appId_date_idx";
DROP INDEX "AppSalesDaily_appId_idx";
DROP INDEX "AppSalesDaily_appId_date_idx";
DROP INDEX "Meta_appId_idx";
