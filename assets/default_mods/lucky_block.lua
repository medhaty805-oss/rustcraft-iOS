-- Lucky Block: a glowing block that does something random when broken.
-- Craft it from 8 planks around a glass block at a crafting table, or get
-- one with `/give lucky_block`. Type `/lucky` for help.

register_block({
    id = "lucky_block",
    name = "Lucky Block",
    hardness = 0.5,
    color = { 1.0, 0.82, 0.12 },
    light_level = 10,
    drops = "none",
})

register_recipe({
    pattern = { "PPP", "PGP", "PPP" },
    key = { P = "planks", G = "glass" },
    output = "lucky_block",
    count = 1,
})

local outcomes = {
    function(e)
        give_item("wood", 16)
        hud_message("Lucky! +16 wood")
    end,
    function(e)
        give_item("stone_pickaxe", 1)
        give_item("cobblestone", 32)
        hud_message("Lucky! A stone pickaxe and cobblestone")
    end,
    function(e)
        spawn_entity("pig", e.x + 0.5, e.y + 1, e.z + 0.5)
        spawn_entity("pig", e.x + 1.5, e.y + 1, e.z + 0.5)
        hud_message("Oink! Pigs appeared")
    end,
    function(e)
        -- A little glass dome around the spot.
        for dx = -1, 1 do
            for dz = -1, 1 do
                if get_block(e.x + dx, e.y + 2, e.z + dz) == "air" then
                    set_block(e.x + dx, e.y + 2, e.z + dz, "glass")
                end
            end
        end
        hud_message("A glass roof appeared above you")
    end,
    function(e)
        spawn_entity("zombie", e.x + 0.5, e.y + 1, e.z + 2.5)
        hud_message("Unlucky... a zombie!")
    end,
    function(e)
        set_player_speed(1.8)
        hud_message("Speed boost! (/lucky reset to undo)")
    end,
}

on_block_break(function(e)
    if e.block ~= "lucky_block" then
        return
    end
    outcomes[math.random(#outcomes)](e)
end)

on_chat_command("lucky", function(args, p)
    if args[1] == "reset" then
        set_player_speed(1.0)
        hud_message("Speed back to normal")
    else
        hud_message("Lucky Block: craft 8 planks + 1 glass, or /give lucky_block")
    end
end)
