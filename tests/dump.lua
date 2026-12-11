-- Text form of the tree returned by `tl.parse` and of its types, in the
-- format of `src/dump.rs`. Only what the parser of `tl` sets is printed, in a
-- fixed field order shared by every node kind.

local NODE_FIELDS = {
   "if_block_n", "key_parsed", "key", "var", "vars", "decltuple", "exps", "value", "itemtype",
   "fn_owner", "name", "implicit_global_function", "is_method", "macrodef", "attribute", "opt",
   "argtype", "typeargs", "args", "min_arity", "rets", "exp", "if_blocks", "from", "to", "step",
   "body", "op", "e1", "e2", "casttype", "newtype", "label", "pkey", "pvalue",
}

local TYPE_FIELDS = {
   "declname", "is_userdata", "is_alias", "is_nested_alias", "def", "typeargs", "t", "typearg",
   "constraint", "is_method", "maybe_method", "min_arity", "args", "rets", "macroexp",
   "elements", "keys", "values", "types", "interface_list", "fields", "meta_fields",
   "display_type", "enumset", "names", "typevals", "is_va", "tuple",
}

local LEAVES = {
   identifier = true, variable = true, type_identifier = true, string = true, number = true,
   integer = true, boolean = true, ["nil"] = true, ["..."] = true, argument = true,
}

local function quote(s)
   return '"' .. s:gsub('[\\"\n\r]', { ["\\"] = "\\\\", ['"'] = '\\"', ["\n"] = "\\n", ["\r"] = "\\r" }) .. '"'
end

local out, depth

local function line(text)
   table.insert(out, string.rep("  ", depth) .. text)
end

local function nested(f, ...)
   depth = depth + 1
   f(...)
   depth = depth - 1
end

local dump_node, dump_type

local function scalar(name, v)
   if v == true then
      line("." .. name .. " = true")
   elseif type(v) == "number" or type(v) == "string" then
      line("." .. name .. " = " .. tostring(v))
   end
end

local function is_type(v)
   return type(v) == "table" and v.typename ~= nil
end

local function dump_field(name, v)
   if v == nil or v == false then
      return
   end
   if type(v) ~= "table" then
      return scalar(name, v)
   end
   line("." .. name)
   if is_type(v) then
      nested(dump_type, v)
   elseif v.kind then
      nested(dump_node, v)
   else
      nested(function()
         for _, item in ipairs(v) do
            if is_type(item) then dump_type(item) else dump_node(item) end
         end
      end)
   end
end

function dump_node(node)
   local text = node.kind .. " " .. node.y .. ":" .. node.x
   if LEAVES[node.kind] then
      text = text .. " " .. quote(node.tk)
   end
   line(text)
   nested(function()
      for _, f in ipairs(NODE_FIELDS) do
         if f == "op" and node.op then
            line(".op = " .. node.op.op .. " " .. node.op.arity)
         elseif f == "label" or f == "attribute" or f == "key_parsed" or f == "pkey" or f == "pvalue" then
            scalar(f, node[f])
         else
            dump_field(f, node[f])
         end
      end
      for _, child in ipairs(node) do
         dump_node(child)
      end
   end)
end

function dump_type(t)
   line(t.typename .. " " .. t.y .. ":" .. t.x)
   nested(function()
      for _, f in ipairs(TYPE_FIELDS) do
         local v = t[f]
         if f == "fields" or f == "meta_fields" then
            if v then
               line("." .. f)
               nested(function()
                  for _, name in ipairs(t[f == "fields" and "field_order" or "meta_field_order"]) do
                     dump_field(name, v[name])
                  end
               end)
            end
         elseif f == "display_type" then
            if v then
               line(".display_type = " .. (v.declname or ""))
            end
         elseif f == "enumset" then
            if v then
               local values = {}
               for k in pairs(v) do
                  table.insert(values, k)
               end
               table.sort(values)
               for _, k in ipairs(values) do
                  line(".enum = " .. quote(k))
               end
            end
         elseif f == "names" then
            if v then
               line(".names = " .. table.concat(v, "."))
            end
         elseif f == "typearg" or f == "declname" then
            scalar(f, v)
         else
            dump_field(f, v)
         end
      end
   end)
end

return function(ast)
   out, depth = {}, 0
   dump_node(ast)
   return table.concat(out, "\n") .. "\n"
end
