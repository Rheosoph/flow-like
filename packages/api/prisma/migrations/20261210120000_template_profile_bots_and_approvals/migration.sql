-- Starter bots bundled with a template profile and server-recorded approvals for linked private apps.
ALTER TABLE "TemplateProfile" ADD COLUMN "bots" JSONB;

ALTER TABLE "TemplateProfile" ADD COLUMN "appApprovals" JSONB;
