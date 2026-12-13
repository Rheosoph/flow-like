ALTER TABLE "AppRollingUsage" ADD COLUMN "nextSweepAt" BIGINT;
ALTER TABLE "AppRollingUsage" ALTER COLUMN "nextSweepAt" SET DEFAULT 0;
CREATE INDEX ASYNC "AppRollingUsage_nextSweepAt_sweptAt_id_idx" ON "AppRollingUsage"("nextSweepAt", "sweptAt", "id");
