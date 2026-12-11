-- NULL or true keeps every existing package listed in Explore and public registry search; false hides app-specific packages while keeping forks and direct installs working.
ALTER TABLE "WasmPackage" ADD COLUMN "listed" BOOLEAN;
