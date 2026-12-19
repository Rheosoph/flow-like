ALTER TABLE "Event" ADD COLUMN "executionTier" TEXT;
ALTER TABLE "ExecutionRun" ADD COLUMN "executionTier" TEXT;
ALTER TABLE "ExecutionRun" ADD COLUMN "hostKind" TEXT;
ALTER TABLE "ExecutionRun" ADD COLUMN "memoryPeakMb" INTEGER;
ALTER TABLE "ExecutionRun" ADD COLUMN "memoryLimitMb" INTEGER;
ALTER TABLE "ExecutionRun" ADD COLUMN "memoryExhausted" BOOLEAN;
ALTER TABLE "ExecutionRun" ADD COLUMN "retryOfRunId" TEXT;
ALTER TABLE "ExecutionRun" ADD COLUMN "retriedAsRunId" TEXT;
ALTER TABLE "ExecutionRun" ADD COLUMN "tierChange" JSONB;

CREATE TABLE "EventExecutionProfile" (
    "id" TEXT NOT NULL,
    "appId" TEXT NOT NULL,
    "learnedTier" TEXT,
    "recentRuns" JSONB,
    "okStreak" INTEGER NOT NULL DEFAULT 0,
    "lastChangeAt" TIMESTAMPTZ(3),
    "lastReason" TEXT,
    "holdUntil" TIMESTAMPTZ(3),
    "updatedAt" TIMESTAMPTZ(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,

    CONSTRAINT "EventExecutionProfile_pkey" PRIMARY KEY ("id")
);

CREATE INDEX ASYNC "EventExecutionProfile_appId_idx" ON "EventExecutionProfile"("appId");
