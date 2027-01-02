class_name Player
extends CharacterBody2D

signal hurt(amount: int)

const SPEED := 180.0
const BULLET := preload("res://scenes/bullet.tscn")

@export var friction := 8.0
@onready var sprite: AnimatedSprite2D = $Sprite
@onready var timer: Timer = $ShootTimer

var health := 5
var coins := 0


func _ready() -> void:
	timer.timeout.connect(_on_timer_timeout)


func _physics_process(delta: float) -> void:
	var direction := Input.get_vector("left", "right", "up", "down")
	velocity = velocity.lerp(direction * SPEED, friction * delta)
	move_and_slide()
	if Input.is_action_just_pressed("dash"):
		position += direction * 40.0


func _process(_delta: float) -> void:
	sprite.rotation += 0.05
	var moths := get_tree().get_nodes_in_group("moths")
	sprite.modulate.a = 1.0 if moths.is_empty() else 0.6
	print("health ", health)


func _on_timer_timeout() -> void:
	var bullet := BULLET.instantiate()
	get_parent().add_child(bullet)
	bullet.global_position = global_position


func hit(by: Node2D, amount: int) -> void:
	health -= amount
	hurt.emit(amount)
	sprite.play("hurt")
	await get_tree().create_timer(0.4).timeout
	by.queue_free()


func buy(item: String, price: int) -> bool:
	if coins < price:
		return false
	await Shop.confirm(item)
	coins -= price
	return true


func talk(npc: Node) -> void:
	set_process_input(false)
	if not npc.has_method("speak"):
		return
	await npc.speak()
	set_process_input(true)
