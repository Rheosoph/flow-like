-- Admin approval of a model and the data classes it may receive; null keeps the legacy vetted flag.
ALTER TABLE "AiActModelRegistry" ADD COLUMN "approval" TEXT;

ALTER TABLE "AiActModelRegistry" ADD COLUMN "allowedData" JSONB;
