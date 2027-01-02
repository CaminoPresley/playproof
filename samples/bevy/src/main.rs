use bevy::prelude::*;

mod enemies;
mod ship;

#[derive(Resource, Default)]
pub struct Score {
    pub points: u32,
    pub combo: f32,
}

fn main() {
    App::new()
        .add_plugins(DefaultPlugins)
        .init_resource::<Score>()
        .add_plugins((ship::ShipPlugin, enemies::EnemyPlugin))
        .add_systems(Startup, setup)
        .add_systems(Update, (cool_down, show_score).chain())
        .run();
}

fn setup(mut commands: Commands) {
    commands.spawn(Camera2d);
    commands.spawn((Text::new("0"), ScoreText));
}

#[derive(Component)]
struct ScoreText;

fn cool_down(mut score: ResMut<Score>, time: Res<Time>) {
    score.combo = (score.combo - time.delta_secs()).max(0.0);
}

fn show_score(score: Res<Score>, mut text: Query<&mut Text, With<ScoreText>>) {
    if !score.is_changed() {
        return;
    }
    for mut text in &mut text {
        text.0 = format!("{}", score.points);
    }
}
