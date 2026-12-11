-- Type errors and warnings of `tl.check` for a program and the modules it
-- loads, one per line, in the format of `check_text` in `conformance.rs`, or
-- nil if the program does not parse.
local tl = ...

return function(source)
   local ast, syntax_errors = tl.parse(source, "foo.tl")
   if #syntax_errors > 0 then
      return nil
   end
   local result = tl.check(ast, "foo.tl", { feat_lax = "off" })
   local out = {}
   for _, name in ipairs(result.env.loaded_order) do
      local r = result.env.loaded[name]
      if r.syntax_errors and #r.syntax_errors > 0 then
         table.insert(out, name .. ": syntax error")
      else
         for _, e in ipairs(r.type_errors) do
            table.insert(out, name .. ":" .. e.y .. ":" .. e.x .. ": " .. e.msg)
         end
         for _, w in ipairs(r.warnings) do
            table.insert(out, name .. ":" .. w.y .. ":" .. w.x .. ": [" .. w.tag .. "] " .. w.msg)
         end
      end
   end
   return table.concat(out, "\n")
end
