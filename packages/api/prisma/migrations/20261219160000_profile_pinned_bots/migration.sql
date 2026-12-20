-- Bots a profile pins to the menu, in order: a custom bot's ID or a built-in bot's system key. NULL pins none.
ALTER TABLE "Profile" ADD COLUMN "pinnedBots" JSONB;
