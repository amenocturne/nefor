---@meta
-- Editor declarations for what the config runner injects into the Lua VM
-- (executor/src/lua/bindings/) and for the `tui` table the frontend plugin
-- provides. Used only by lua-language-server; never loaded at runtime.

---@class nefor.SendResult
---@field ok boolean
---@field error? string

---@class nefor.ExecResult
---@field code? integer
---@field signal? integer
---@field stdout string
---@field stderr string

---@class nefor.ExecOptions
---@field cwd? string
---@field env? table<string, string>
---@field stdin? string

---@class nefor.DeliveryError
---@field code 'invalid_framing'|'unavailable'|'writer_closed'|'failed'
---@field message string

---@class nefor.LogEntryError
---@field code 'invalid_log_entry'
---@field message string

---@class nefor.engine
---@field version fun(): string
---@field release_version string
---@field executable fun(): string?, string?
---@field now fun(): string
---@field cwd fun(): string?, string?
---@field plugins fun(): string[]
---@field defer fun(callback: fun())
---@field deliver fun(peer: string, payload: string): true?, nefor.DeliveryError?
---@field deliver_batch fun(peer: string, payloads: string[]): true?, nefor.DeliveryError?
---@field send fun(...: any)
---@field try_send fun(...: any): any
---@field try_send_indexed fun(...: any): any
---@field close_input fun(peer: string): true?, nefor.DeliveryError?
---@field error_kind fun(value: any): string?
---@field check_log_entry fun(value: any): true?, nefor.LogEntryError?
---@field check_frame fun(value: any): any
---@field publish fun(batch: any[]): integer?, nefor.LogEntryError?
---@field exit fun(code: integer)
---@field exec fun(argv: string[], opts?: nefor.ExecOptions): nefor.ExecResult?, string?

---@class nefor.fs
---@field data_root fun(): string
---@field exists fun(path: string): boolean
---@field is_file fun(path: string): boolean
---@field is_regular_file fun(path: string): boolean
---@field is_dir fun(path: string): boolean
---@field is_symlink fun(path: string): boolean
---@field is_executable fun(path: string): boolean
---@field canonical_dir fun(path: string): string?, string?
---@field read fun(path: string): string?, string?
---@field read_link fun(path: string): string?, string?
---@field list_dir fun(path: string): table[]?, string?
---@field list_dir_physical fun(path: string): table[]?, string?
---@field mkdir_p fun(path: string): nefor.SendResult
---@field temp_dir fun(parent: string): any
---@field symlink fun(target: string, link: string): nefor.SendResult
---@field remove fun(path: string): nefor.SendResult
---@field remove_dir_all fun(path: string): nefor.SendResult
---@field write_file fun(path: string, content: string): nefor.SendResult
---@field create_file fun(path: string, content: string): nefor.SendResult
---@field open_append fun(...: any): any
---@field open_verified_append fun(...: any): any
---@field sync_file fun(...: any): any

---@class nefor.json
---@field encode fun(value: any): string?, string? the text, or nil and why the value is not JSON
---@field decode fun(text: string): any, string? the value, or nil and an error; JSON null is not nil
---@field is_array fun(value: any): boolean
---@field mark_array fun(table: table): table
---@field null any

---@class nefor.log
---@field debug fun(message: string, fields?: table)
---@field info fun(message: string, fields?: table)
---@field warn fun(message: string, fields?: table)
---@field error fun(message: string, fields?: table)

---@class nefor.bus
---@field set_resumed_predicate fun(predicate: fun(...: any): any)
---@field on_event fun(pattern: any, handler: fun(...: any))
---@field on_fold fun(handler: fun(...: any), with_index?: any)
---@field on_entry fun(handler: fun(...: any))

---@class nefor.process.Handle
---@field kill fun(self: nefor.process.Handle)
---@field write_stdin fun(self: nefor.process.Handle, bytes: string)

---@class nefor.process.SpawnOptions
---@field cmd string
---@field args? string[]
---@field cwd? string
---@field env? table<string, string>
---@field stdin? string
---@field stdin_piped? boolean
---@field on_stdout? fun(line: string)
---@field on_stderr? fun(line: string)
---@field on_exit? fun(code: integer)

---@class nefor.process
---@field spawn fun(opts: nefor.process.SpawnOptions): nefor.process.Handle?, string?
---@field after fun(...: any): any
---@field connect_unix_lines fun(...: any): any

---@class nefor.plugins
---@field spawn fun(opts: table): any

---@class nefor.runtime
---@field argv string[]

--- Fields the Rust executor installs are declared above. Lua libraries under
--- `lua/nefor/` add more at runtime (`nefor.actors`, `nefor.agent`, ...), so
--- the table also accepts any other key.
---@class nefor.Child
---@field write fun(self: nefor.Child, line: string): true?, nefor.DeliveryError?
---@field close fun(self: nefor.Child): true?, nefor.DeliveryError?
---@field kill fun(self: nefor.Child): true?, nefor.DeliveryError?

---@class nefor.SpawnOptions
---@field command string[]
---@field on_stdout? fun(line: string)
---@field on_stderr? fun(line: string)
---@field on_exit? fun(code: integer)

---@class nefor
---@field spawn fun(options: nefor.SpawnOptions): nefor.Child?, string?
---@field version string
---@field engine nefor.engine
---@field fs nefor.fs
---@field json nefor.json
---@field log nefor.log
---@field bus nefor.bus
---@field process nefor.process
---@field plugins nefor.plugins
---@field runtime nefor.runtime
---@field [string] any
nefor = {}

--- Absolute directory of the loaded `init.lua`, set before the config runs.
---@type string
NEFOR_CONFIG_DIR = nil

--- Frontend widget library provided by the TUI plugin.
---@class tui
---@field [string] any
tui = {}

--- Entry points the executor looks up by name after the config has loaded.
---@type fun(...: any): any
invoke_from_plugin = nil
---@type fun(...: any): any
invoke_from_plugin_batch = nil
---@type fun(...: any): any
on_process_observation = nil
