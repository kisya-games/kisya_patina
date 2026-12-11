-- Lua code `tl gen` writes for a program: `tl.check_string` in an
-- environment with the given target and compat mode, then `tl.generate` of
-- the checked tree. Returns nil if the program does not parse.
local tl = ...

return function(source, target, compat)
   local env = tl.new_env({ defaults = { gen_target = target, gen_compat = compat, feat_lax = "off" } })
   local result = tl.check_string(source, env, "foo.tl")
   if #result.syntax_errors > 0 then
      return nil
   end
   return (tl.generate(result.ast, target, { preserve_indent = true, preserve_newlines = true }))
end
