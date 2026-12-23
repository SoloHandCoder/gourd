use gourd_plugin::*;

#[data]
#[derive(Default)]
struct Order {
    what: String,
    amount: i32,
}

#[plugin(name = "Other", priority = 5)]
fn main(server: &mut Setup) {
    server.service("double", |n: i64| n * 2);
    server.service("order", |o: Order| format!("{} {}", o.amount, o.what));
    // calls back into the plugin that is waiting for this answer
    server.service("circle", |_: ()| call_service::<i64>("probe", &1).unwrap_err().message().to_string());
    server.service("crash", |_: ()| -> i64 { panic!("on purpose") });
    server.on_message("ping", |n: i32| {
        if n < 6 {
            emit("pong", &(n + 1));
        }
    });
    server.on_quit(|e| broadcast(format!("other saw {} leave", e.player.name())));
    server.command("other", |ctx| ctx.reply("other is here"));
}
