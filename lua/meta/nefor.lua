---@meta
-- What a config can call: the `nefor` table, which the Lua executor puts there before
-- init.lua runs (executor/src/lua/bindings/). Editors read this file for completion; it is
-- never loaded. docs/config.md shows how the parts are used together.
--
-- Unless a function says otherwise, a wrong argument raises and a failure of the outside
-- world is returned as `nil, reason`.

-- A program that runs ------------------------------------------------------------------

---@class nefor.SpawnOptions
---@field command string[] the program and its arguments; no shell in between
---@field on_stdout? fun(line: string) without it, stdout is dropped
---@field on_stderr? fun(line: string) without it, stderr is dropped
---@field on_exit? fun(code: integer) after the last line; 128 plus the signal's number when a signal ended it

---@class nefor.DeliveryError
---@field code 'invalid_framing'|'unavailable'|'writer_closed'|'failed' a line feed inside the line; stdin is closed; the writer is gone; anything else
---@field message string

--- Every call only queues what it does. `true` says it was queued, not that the program
--- has read it.
---@class nefor.Child
---@field write fun(self: nefor.Child, line: string): true?, nefor.DeliveryError? one line to its stdin
---@field close fun(self: nefor.Child): true?, nefor.DeliveryError? end its stdin after the lines written before
---@field kill fun(self: nefor.Child): true?, nefor.DeliveryError? SIGKILL to it and every program of its process group

-- The engine and its bus ---------------------------------------------------------------

--- One entry of the bus.
---@class nefor.Entry
---@field ts string when it was sent
---@field origin string "step" for what Lua sent
---@field target? string whom it was meant for; the engine only carries it
---@field payload string the text that was sent

---@class nefor.LogEntryError
---@field code 'invalid_log_entry'
---@field message string

---@class nefor.ExecOptions
---@field cwd? string
---@field env? table<string, string> added to the environment it inherits
---@field stdin? string

---@class nefor.ExecResult
---@field code? integer missing when a signal ended it
---@field signal? integer
---@field stdout string
---@field stderr string

---@class nefor.engine
---@field send fun(payload: string, target?: string) put a line on the bus; raises when it has a line feed inside
---@field try_send fun(payload: string, target?: string): true?, nefor.DeliveryError? `send` that returns the refusal
---@field try_send_indexed fun(payload: string, target?: string): integer?, nefor.DeliveryError? `try_send` that returns the position of the entry
---@field check_frame fun(payload: string, target?: string): true?, nefor.DeliveryError? would `try_send` take it? Sends nothing
---@field error_kind fun(value: any): string? the `code` of an error that `send` raised
---@field publish fun(entries: nefor.Entry[]): integer?, nefor.LogEntryError? put whole entries on the bus, all or none; returns the last position
---@field check_log_entry fun(value: any): true?, nefor.LogEntryError? would `publish` take it?
---@field exit fun(code: integer) end the engine, and with it the config
---@field exec fun(argv: string[], opts?: nefor.ExecOptions): nefor.ExecResult?, string? run a program and wait for it. The text says what went wrong, and comes with the result when the program ended with anything but 0. Nothing else happens meanwhile, so use it before the config starts its actors
---@field refuse_sync_processes fun() from now on `exec`, `os.execute` and `io.popen` raise. Only while init.lua runs
---@field defer fun(callback: fun()) call it once what runs now is done
---@field now fun(): string the time, as entries write it
---@field cwd fun(): string?
---@field executable fun(): string?, string? the path of the engine that runs
---@field version fun(): string the version with the commit it was built from
---@field release_version string the version alone, such as "0.5.0"

---@class nefor.bus
---@field on_event fun(pattern: string, handler: fun(entry: nefor.Entry)) new entries whose payload is JSON with this `body.kind`; `"chat.*"` takes every kind that starts so
---@field on_entry fun(handler: fun(entry: nefor.Entry, position: integer), start_position?: integer): integer every new entry, or every one from a position (the first is 1). Returns the end of the log at this moment

---@class nefor.process
---@field after fun(milliseconds: integer, callback: fun()): fun() call it later; the function it returns cancels that
---@field connect_unix_lines fun(path: string, on_line: fun(line: string), on_closed: fun(reason: string)): fun(line: string) lines over a Unix socket. The function it returns writes; a line must end with "\n"

-- Files, JSON and the log --------------------------------------------------------------

---@class nefor.FileResult
---@field ok boolean
---@field error? string

--- An open file to append to. Each method returns true, or nil and the reason.
---@class nefor.AppendFile
---@field write fun(self: nefor.AppendFile, bytes: string): true?, string?
---@field flush fun(self: nefor.AppendFile): true?, string?
---@field check_path fun(self: nefor.AppendFile, path: string): true?, string? is this still the file at `path`?
---@field sync fun(self: nefor.AppendFile, path: string): true?, string? `check_path`, and wait until file and folder are on the disk
---@field close fun(self: nefor.AppendFile): boolean

---@class nefor.fs
---@field data_root fun(): string the data folder, NEFOR_DATA_DIR
---@field exists fun(path: string): boolean
---@field is_file fun(path: string): boolean follows links
---@field is_regular_file fun(path: string): boolean a link is not one
---@field is_dir fun(path: string): boolean follows links
---@field is_symlink fun(path: string): boolean
---@field is_executable fun(path: string): boolean
---@field canonical_dir fun(path: string): string?, string? the folder's path without links
---@field read fun(path: string): string?, string? the bytes of a file
---@field read_link fun(path: string): string?
---@field sha256_file fun(path: string): string?, string? of a regular file, in hex
---@field list_dir fun(path: string): { name: string, is_dir: boolean, modified_at?: number }[]?, string? in no order
---@field list_dir_physical fun(path: string): { name: string, kind: 'directory'|'file'|'other' }[]?, string? follows no links
---@field mkdir_p fun(path: string): nefor.FileResult
---@field temp_dir fun(parent: string): string?, string? a new empty folder in `parent`; removing it is up to you
---@field symlink fun(target: string, link: string): nefor.FileResult
---@field remove fun(path: string): nefor.FileResult a file or a link
---@field remove_dir_all fun(path: string): nefor.FileResult
---@field write_file fun(path: string, content: string): nefor.FileResult replaces what is there; the text is UTF-8
---@field create_file fun(path: string, content: string): nefor.FileResult fails when something is there; never leaves half a file
---@field open_append fun(path: string): nefor.AppendFile?, string?
---@field open_verified_append fun(path: string, chunks: string[]): nefor.AppendFile?, string? only if the file has exactly these bytes, one chunk after another
---@field sync_file fun(path: string): boolean, string? wait until the file and its folder are on the disk

---@class nefor.json
---@field encode fun(value: any): string?, string? the text, or nil and why the value is not JSON
---@field decode fun(text: string): any, string? the value, or nil and an error. JSON null is a value of its own: compare with `nefor.json.decode("null")`
---@field is_array fun(value: any): boolean
---@field mark_array fun(table: table): table so that an empty table becomes `[]` and not `{}`

---@class nefor.log
---@field debug fun(message: string, fields?: table)
---@field info fun(message: string, fields?: table)
---@field warn fun(message: string, fields?: table)
---@field error fun(message: string, fields?: table)

---@class nefor.runtime
---@field argv string[] the arguments the config got

---@class nefor
---@field spawn fun(options: nefor.SpawnOptions): nefor.Child?, string? start a program; the text says why it did not start
---@field version string
---@field engine nefor.engine
---@field fs nefor.fs
---@field json nefor.json
---@field log nefor.log
---@field bus nefor.bus
---@field process nefor.process
---@field runtime nefor.runtime
---@field [string] any test programs add their own
nefor = {}

--- The folder of init.lua, as an absolute path.
---@type string
NEFOR_CONFIG_DIR = nil

--- The widgets, while a frontend draws with them (lua/libs/tui).
---@class tui
---@field [string] any
tui = {}
