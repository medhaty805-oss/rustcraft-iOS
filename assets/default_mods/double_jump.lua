-- Double Jump: press jump again while in the air to jump a second time.
-- `/doublejump off` disables it, `/doublejump on` turns it back on.

local enabled = true
local used = {}

on_player_tick(function(p)
    if p.on_ground then
        used[p.id] = false
        return
    end
    if enabled and p.jump_pressed and not used[p.id] then
        used[p.id] = true
        set_player_velocity(nil, 8.5, nil)
    end
end)

on_chat_command("doublejump", function(args, p)
    if args[1] == "off" then
        enabled = false
    elseif args[1] == "on" then
        enabled = true
    end
    hud_message("Double jump is " .. (enabled and "on" or "off"))
end)
