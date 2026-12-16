-- Whether the Arr said it runs on a Mac at its last sync, whose disks read a folder's name
-- whatever its case and Unicode form. Unknown until that sync, read as Linux meanwhile.
ALTER TABLE instances ADD COLUMN arr_on_mac INTEGER NOT NULL DEFAULT 0;
