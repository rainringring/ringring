ALTER TABLE todos
    ADD COLUMN user_id BIGINT UNSIGNED NULL,
    ADD INDEX todos_owner_id (user_id, id),
    ADD INDEX todos_owner_completed_id (user_id, completed, id),
    ADD CONSTRAINT todos_user_fk FOREIGN KEY (user_id) REFERENCES users (id);
