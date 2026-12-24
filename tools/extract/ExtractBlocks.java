// Dumps block facts next to blocks.json: sounds, fire odds, door behaviour. Run through tools/extract/extract.sh.
import com.google.gson.*;
import java.lang.reflect.Field;
import java.nio.file.*;
import java.util.Map;
import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.properties.*;

public class ExtractBlocks {
  /** Value of the first field of a type, looked up through the class hierarchy. */
  static <T> T find(Object o, Class<T> type) throws Exception {
    for (Class<?> c = o.getClass(); c != Object.class; c = c.getSuperclass())
      for (Field f : c.getDeclaredFields())
        if (f.getType() == type && !java.lang.reflect.Modifier.isStatic(f.getModifiers())) { f.setAccessible(true); return type.cast(f.get(o)); }
    return null;
  }
  static JsonArray sounds(SoundEvent... s) {
    JsonArray a = new JsonArray();
    for (SoundEvent e : s) a.add(BuiltInRegistries.SOUND_EVENT.getKey(e).getPath());
    return a;
  }
  static int odds(String field, Block b) throws Exception {
    Field f = FireBlock.class.getDeclaredField(field);
    f.setAccessible(true);
    return ((Map<?, ?>) f.get(Blocks.FIRE)).get(b) instanceof Integer i ? i : 0;
  }
  public static void main(String[] args) throws Exception {
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    JsonObject out = new JsonObject();
    // colour ids on maps, one per state or a single one for all of them
    JsonArray map = new JsonArray();
    for (Block b : BuiltInRegistries.BLOCK) {
      JsonArray colors = new JsonArray();
      for (var s : b.getStateDefinition().getPossibleStates()) colors.add(s.getMapColor(null, null).id);
      if (colors.asList().stream().distinct().count() == 1) map.add(colors.get(0)); else map.add(colors);
      JsonObject o = new JsonObject();
      b.defaultBlockState().getSounds().ifPresent(k -> o.addProperty("sounds", k.identifier().getPath()));
      int ignite = odds("igniteOdds", b), burn = odds("burnOdds", b);
      if (ignite + burn > 0) { JsonArray a = new JsonArray(); a.add(ignite); a.add(burn); o.add("fire", a); }
      // close and open sound
      if (b instanceof DoorBlock || b instanceof TrapDoorBlock) {
        BlockSetType t = find(b, BlockSetType.class);
        o.add("open", b instanceof DoorBlock ? sounds(t.doorClose(), t.doorOpen()) : sounds(t.trapdoorClose(), t.trapdoorOpen()));
        if (!t.canOpenByHand()) o.addProperty("locked", true);
      } else if (b instanceof FenceGateBlock) {
        WoodType t = find(b, WoodType.class);
        o.add("open", sounds(t.fenceGateClose(), t.fenceGateOpen()));
      }
      for (var t : BuiltInRegistries.BLOCK_ENTITY_TYPE)
        if (t.isValid(b.defaultBlockState())) o.addProperty("entity", BuiltInRegistries.BLOCK_ENTITY_TYPE.getKey(t).getPath());
      out.add(BuiltInRegistries.BLOCK.getKey(b).getPath(), o);
    }
    Files.writeString(Path.of(args[0]).resolve("block_extra.json"), out.toString());
    Files.writeString(Path.of(args[0]).resolve("map_colors.json"), map.toString());
    System.exit(0);
  }
}
