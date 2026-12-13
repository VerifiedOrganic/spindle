-- A manual review can be adopted mid-run only while its chapter prose still
-- matches the manuscript observed by the summary writer. Older rows carry no proof.
ALTER TABLE chapter_summary ADD COLUMN reviewed_prose_digest TEXT;
