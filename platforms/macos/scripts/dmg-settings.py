# dmgbuild loads this file with the values passed through -D in defines.
format = "UDZO"
filesystem = "HFS+"
files = [defines["app"]]
symlinks = {"Applications": "/Applications"}
background = defines["background"]
window_rect = ((200, 120), (660, 400))
icon_size = 128
text_size = 13
icon_locations = {"Tsuzuki.app": (170, 190), "Applications": (490, 190)}
