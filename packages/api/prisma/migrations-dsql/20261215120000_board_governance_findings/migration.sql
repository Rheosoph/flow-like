ALTER TABLE "AppBoardScore" ALTER COLUMN "security" DROP NOT NULL;
ALTER TABLE "AppBoardScore" ALTER COLUMN "privacy" DROP NOT NULL;
ALTER TABLE "AppBoardScore" ALTER COLUMN "performance" DROP NOT NULL;
ALTER TABLE "AppBoardScore" ALTER COLUMN "governance" DROP NOT NULL;
ALTER TABLE "AppBoardScore" ALTER COLUMN "reliability" DROP NOT NULL;
ALTER TABLE "AppBoardScore" ALTER COLUMN "cost" DROP NOT NULL;
ALTER TABLE "AppBoardScore" ALTER COLUMN "worstScore" DROP NOT NULL;
ALTER TABLE "AppBoardScore" ADD COLUMN "facts" JSONB;
ALTER TABLE "AppBoardScore" ADD COLUMN "factsVersion" INTEGER;

CREATE TABLE "GovernanceFindingAcceptance" (
    "id" TEXT NOT NULL,
    "appId" TEXT NOT NULL,
    "boardId" TEXT NOT NULL,
    "fingerprint" TEXT NOT NULL,
    "rule" TEXT NOT NULL,
    "kind" TEXT NOT NULL,
    "reason" TEXT NOT NULL,
    "acceptedBy" TEXT NOT NULL,
    "createdAt" TIMESTAMPTZ(3) NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "expiresAt" TIMESTAMPTZ(3),
    "revokedAt" TIMESTAMPTZ(3),

    CONSTRAINT "GovernanceFindingAcceptance_pkey" PRIMARY KEY ("id")
);

CREATE TABLE "GovernanceAssessmentPolicy" (
    "id" TEXT NOT NULL,
    "policy" JSONB NOT NULL,
    "updatedAt" TIMESTAMPTZ(3) NOT NULL,
    "updatedBy" TEXT,

    CONSTRAINT "GovernanceAssessmentPolicy_pkey" PRIMARY KEY ("id")
);

CREATE INDEX ASYNC "GovernanceFindingAcceptance_appId_idx" ON "GovernanceFindingAcceptance"("appId");

CREATE INDEX ASYNC "GovernanceFindingAcceptance_appId_fingerprint_idx" ON "GovernanceFindingAcceptance"("appId", "fingerprint");

ALTER TABLE "GovernanceFindingAcceptance" ADD CONSTRAINT "GovernanceFindingAcceptance_appId_fkey" FOREIGN KEY ("appId") REFERENCES "App"("id") ON DELETE CASCADE ON UPDATE CASCADE NOT VALID;

ALTER TABLE ASYNC "GovernanceFindingAcceptance" VALIDATE CONSTRAINT "GovernanceFindingAcceptance_appId_fkey";
