-- Underlay's starting point for Hyprland. It is yours: written once and
-- never touched again. The Mac's Command key is SUPER here.
--
--   SUPER Return   terminal          SUPER Space      launcher
--   SUPER Q        close window      SUPER F          full screen
--   SUPER 1-9      workspace         SUPER SHIFT 1-9  move the window there
--   three fingers sideways           next and previous workspace
--
-- https://wiki.hypr.land/configuring/ has every option.

hl.monitor({ output = "", mode = "preferred", position = "auto", scale = "auto" })

local terminal = "kitty"
local menu     = "fuzzel"
local files    = "nautilus"
local browser  = "chromium"

hl.on("hyprland.start", function()
    hl.exec_cmd("waybar")
    hl.exec_cmd("mako")
    hl.exec_cmd("/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1")
    -- The keys, once: an empty screen says nothing of them.
    hl.exec_cmd([[sh -c 'f=$HOME/.local/state/underlay-hello; [ -e $f ] || { mkdir -p ${f%/*}; touch $f; sleep 2; notify-send -t 20000 "Hyprland" "SUPER is the Command key.\nSUPER Return: terminal\nSUPER Space: launcher\nSUPER Q: close a window\nMore in ~/.config/hypr/hyprland.lua"; }']])
end)

hl.env("XCURSOR_SIZE", "24")
hl.env("HYPRCURSOR_SIZE", "24")

hl.config({
    general = {
        gaps_in     = 4,
        gaps_out    = 10,
        border_size = 1,
        col = {
            active_border   = "rgba(35b4f0cc)",
            inactive_border = "rgba(ffffff12)",
        },
        layout = "dwindle",
    },

    decoration = {
        rounding = 10,
        shadow = { enabled = true, range = 18, render_power = 3, color = 0x50000000 },
        blur   = { enabled = true, size = 6, passes = 2 },
    },

    animations = { enabled = true },

    input = {
        kb_layout    = "us",
        follow_mouse = 1,
        touchpad = {
            natural_scroll       = true,
            tap_to_click         = true,
            clickfinger_behavior = true,
            disable_while_typing = true,
        },
    },

    dwindle = { preserve_split = true },

    misc = {
        force_default_wallpaper  = 0,
        disable_hyprland_logo    = true,
        disable_splash_rendering = true,
        background_color         = "rgb(0d1014)",
    },

    ecosystem = { no_donation_nag = true, no_update_news = true },
})

hl.curve("settle", { type = "bezier", points = { {0.2, 0.9}, {0.1, 1} } })
hl.animation({ leaf = "windows",    enabled = true, speed = 4, bezier = "settle", style = "popin 92%" })
hl.animation({ leaf = "fade",       enabled = true, speed = 4, bezier = "settle" })
hl.animation({ leaf = "workspaces", enabled = true, speed = 5, bezier = "settle", style = "slide" })

hl.gesture({ fingers = 3, direction = "horizontal", action = "workspace" })

local mod = "SUPER"

hl.bind(mod .. " + Return", hl.dsp.exec_cmd(terminal))
hl.bind(mod .. " + Space",  hl.dsp.exec_cmd(menu))
hl.bind(mod .. " + E",      hl.dsp.exec_cmd(files))
hl.bind(mod .. " + B",      hl.dsp.exec_cmd(browser))
hl.bind(mod .. " + Q",      hl.dsp.window.close())
hl.bind(mod .. " + F",      hl.dsp.window.fullscreen())
hl.bind(mod .. " + V",      hl.dsp.window.float({ action = "toggle" }))
hl.bind(mod .. " + SHIFT + E", hl.dsp.exit())
hl.bind(mod .. " + SHIFT + S", hl.dsp.exec_cmd('grim -g "$(slurp)" - | wl-copy'))

for _, d in ipairs({ "left", "right", "up", "down" }) do
    hl.bind(mod .. " + " .. d,         hl.dsp.focus({ direction = d }))
    hl.bind(mod .. " + SHIFT + " .. d, hl.dsp.window.move({ direction = d }))
end

for i = 1, 9 do
    hl.bind(mod .. " + " .. i,         hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + SHIFT + " .. i, hl.dsp.window.move({ workspace = i }))
end

hl.bind(mod .. " + mouse:272", hl.dsp.window.drag(),   { mouse = true })
hl.bind(mod .. " + mouse:273", hl.dsp.window.resize(), { mouse = true })

hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("wpctl set-volume -l 1 @DEFAULT_AUDIO_SINK@ 5%+"), { locked = true, repeating = true })
hl.bind("XF86AudioLowerVolume", hl.dsp.exec_cmd("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-"),      { locked = true, repeating = true })
hl.bind("XF86AudioMute",        hl.dsp.exec_cmd("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"),     { locked = true })

hl.window_rule({
    name  = "suppress-maximize-events",
    match = { class = ".*" },
    suppress_event = "maximize",
})
