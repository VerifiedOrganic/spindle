-- The save point ID exists before its snapshot or report is published.
CREATE TABLE checkpoint_operation (
    project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    branch_id TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL,
    book_number INTEGER NOT NULL CHECK (book_number > 0),
    start_chapter INTEGER NOT NULL CHECK (start_chapter > 0),
    end_chapter INTEGER NOT NULL CHECK (end_chapter >= start_chapter),
    input_digest TEXT NOT NULL,
    save_point_id TEXT NOT NULL UNIQUE,
    report_json TEXT,
    PRIMARY KEY (project_id, branch_id, run_id, book_number, start_chapter, end_chapter, input_digest)
);
