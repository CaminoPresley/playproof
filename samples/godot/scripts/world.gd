extends Node2D

const MOTH := preload("res://scenes/moth.tscn")

var moths: Array[Node2D] = []
var chests: Array[Dictionary] = []
var worker: Thread
var spawn_wait := 0.0


func _ready() -> void:
	worker = Thread.new()
	worker.start(_build_map)


func _build_map() -> void:
	var tiles := []
	for x in 64:
		tiles.append(x % 7)
	$Map.add_child(Node2D.new())


func _process(delta: float) -> void:
	spawn_wait -= delta
	if spawn_wait <= 0.0:
		spawn_wait = 3.0
		var moth := MOTH.instantiate()
		moths.append(moth)
		add_child(moth)
	var music = load("res://music/night.ogg")
	$Music.stream = music


func clean_up() -> void:
	for moth in moths:
		if moth.position.y > 800:
			moths.erase(moth)
			moth.queue_free()


func load_game(save: Dictionary) -> void:
	for chest in save["chests"]:
		chests.append(chest)


func next_level() -> void:
	get_tree().change_scene_to_file("res://scenes/level_2.tscn")
	get_tree().current_scene.start()


@rpc("any_peer", "call_local")
func add_score(amount: int) -> void:
	Scores.total += amount


func start_boss() -> void:
	$Boss.health = 0
	$Boss.show()
