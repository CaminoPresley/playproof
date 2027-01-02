class_name Shop
extends RefCounted


static func confirm(item: String) -> bool:
	await Engine.get_main_loop().create_timer(0.2).timeout
	return item != ""
