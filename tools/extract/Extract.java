// Dumps facts the official data generator leaves out (hardness, shapes, light, entity sizes...).
// Run through tools/extract/extract.sh.
import com.google.gson.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;
import net.minecraft.SharedConstants;
import net.minecraft.core.*;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.syncher.*;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.ai.attributes.*;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.*;
import net.minecraft.world.level.block.state.properties.Property;
import net.minecraft.world.level.material.*;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.shapes.*;

public class Extract {
  static final List<JsonArray> shapes = new ArrayList<>();
  static final Map<String, Integer> shapeIds = new HashMap<>();

  static int shape(VoxelShape s) {
    JsonArray a = new JsonArray();
    for (AABB b : s.toAabbs()) for (double d : new double[] {b.minX, b.minY, b.minZ, b.maxX, b.maxY, b.maxZ}) a.add(d);
    return shapeIds.computeIfAbsent(a.toString(), k -> { shapes.add(a); return shapes.size() - 1; });
  }

  static JsonArray arr(List<Integer> l) {
    // one value when every state agrees
    JsonArray a = new JsonArray();
    if (new HashSet<>(l).size() == 1) a.add(l.get(0)); else l.forEach(a::add);
    return a;
  }

  /// Some properties of blocks ask for tags, which a server only knows once it has read its data.
  static void bindTags() throws Exception {
    Path dir = Path.of("gen/out/data/minecraft/tags/block");
    Map<net.minecraft.tags.TagKey<Block>, List<Holder<Block>>> tags = new HashMap<>();
    try (var files = Files.walk(dir)) {
      for (Path f : files.filter(f -> f.toString().endsWith(".json")).toList()) {
        String name = dir.relativize(f).toString().replace(".json", "");
        Set<Holder<Block>> all = new LinkedHashSet<>();
        collect(dir, name, all);
        tags.put(net.minecraft.tags.TagKey.create(net.minecraft.core.registries.Registries.BLOCK, net.minecraft.resources.Identifier.parse(name)), List.copyOf(all));
      }
    }
    var read = new net.minecraft.tags.TagLoader.LoadResult<Block>(net.minecraft.core.registries.Registries.BLOCK, tags);
    BuiltInRegistries.BLOCK.prepareTagReload(read).apply();
  }
  static void collect(Path dir, String name, Set<Holder<Block>> all) throws Exception {
    for (JsonElement v : JsonParser.parseString(Files.readString(dir.resolve(name + ".json"))).getAsJsonObject().getAsJsonArray("values")) {
      String id = (v.isJsonObject() ? v.getAsJsonObject().get("id") : v).getAsString();
      if (id.startsWith("#")) collect(dir, id.substring(1).replace("minecraft:", ""), all);
      else all.add(BuiltInRegistries.BLOCK.get(net.minecraft.resources.Identifier.parse(id)).orElseThrow());
    }
  }

  @SuppressWarnings({"unchecked", "rawtypes"})
  public static void main(String[] args) throws Exception {
    SharedConstants.tryDetectVersion();
    Bootstrap.bootStrap();
    bindTags();
    Path out = Path.of(args[0]);
    BlockGetterHolder g = new BlockGetterHolder();
    JsonArray blocks = new JsonArray();
    JsonObject instruments = new JsonObject();
    for (Block b : BuiltInRegistries.BLOCK) {
      JsonObject o = new JsonObject();
      o.addProperty("name", BuiltInRegistries.BLOCK.getKey(b).getPath());
      o.addProperty("class", b.getClass().getSimpleName());
      o.addProperty("item", BuiltInRegistries.ITEM.getId(b.asItem()));
      JsonArray props = new JsonArray();
      for (Property p : b.getStateDefinition().getProperties()) {
        JsonArray pa = new JsonArray();
        pa.add(p.getName());
        for (Object v : p.getPossibleValues()) pa.add(p.getName((Comparable) v));
        props.add(pa);
      }
      o.add("props", props);
      List<BlockState> states = b.getStateDefinition().getPossibleStates();
      o.addProperty("first", Block.getId(states.get(0)));
      o.addProperty("default", Block.getId(b.defaultBlockState()));
      BlockState d = b.defaultBlockState();
      o.addProperty("hardness", d.getDestroySpeed(g.e, BlockPos.ZERO));
      o.addProperty("resistance", b.getExplosionResistance());
      o.addProperty("friction", b.getFriction());
      o.addProperty("speed", b.getSpeedFactor());
      o.addProperty("jump", b.getJumpFactor());
      o.addProperty("tool", d.requiresCorrectToolForDrops());
      o.addProperty("push", d.getPistonPushReaction().name().toLowerCase());
      String ins = d.instrument().getSerializedName();
      if (!instruments.has(ins)) instruments.add(ins, new JsonArray());
      if (!ins.equals("harp")) instruments.getAsJsonArray(ins).add(BuiltInRegistries.BLOCK.getKey(b).getPath());
      o.addProperty("loot", b.getLootTable().map(k -> k.identifier().getPath()).orElse(""));
      List<Integer> flags = new ArrayList<>(), light = new ArrayList<>(), damp = new ArrayList<>(), col = new ArrayList<>(),
          outl = new ArrayList<>(), occ = new ArrayList<>(), fluid = new ArrayList<>(), sturdy = new ArrayList<>();
      for (BlockState s : states) {
        int f = 0;
        if (s.isAir()) f |= 1;
        if (s.canBeReplaced()) f |= 2;
        if (s.isSolid()) f |= 4;
        if (s.propagatesSkylightDown()) f |= 8;
        if (s.useShapeForLightOcclusion()) f |= 16;
        if (s.canOcclude()) f |= 32;
        if (s.isRandomlyTicking()) f |= 64;
        if (s.ignitedByLava()) f |= 128;
        if (s.isRedstoneConductor(g.e, BlockPos.ZERO)) f |= 256;
        if (s.isCollisionShapeFullBlock(g.e, BlockPos.ZERO)) f |= 512;
        if (s.hasBlockEntity()) f |= 1024;
        if (s.isSuffocating(g.e, BlockPos.ZERO)) f |= 2048;
        if (s.isSignalSource()) f |= 4096;
        if (s.hasAnalogOutputSignal()) f |= 8192;
        flags.add(f);
        light.add(s.getLightEmission());
        damp.add(s.getLightDampening());
        col.add(shape(s.getCollisionShape(g.e, BlockPos.ZERO)));
        outl.add(shape(s.getShape(g.e, BlockPos.ZERO)));
        occ.add(shape(s.getOcclusionShape()));
        FluidState fs = s.getFluidState();
        int kind = fs.isEmpty() ? 0 : fs.getType() == Fluids.WATER ? 1 : 2;
        fluid.add(kind | (fs.isSource() ? 4 : 0) | fs.getAmount() << 3 | (fs.isFalling() ? 128 : 0));
        int st = 0;
        for (Direction dir : Direction.values()) for (SupportType t : SupportType.values())
          if (s.isFaceSturdy(g.e, BlockPos.ZERO, dir, t)) st |= 1 << (t.ordinal() * 6 + dir.ordinal());
        sturdy.add(st);
      }
      o.add("flags", arr(flags)); o.add("light", arr(light)); o.add("damp", arr(damp)); o.add("collision", arr(col));
      o.add("outline", arr(outl)); o.add("occlusion", arr(occ)); o.add("fluid", arr(fluid)); o.add("sturdy", arr(sturdy));
      blocks.add(o);
    }
    JsonObject bo = new JsonObject();
    bo.add("blocks", blocks);
    JsonArray sh = new JsonArray(); shapes.forEach(sh::add); bo.add("shapes", sh);
    Files.writeString(out.resolve("blocks.json"), bo.toString());
    Files.writeString(out.resolve("instruments.json"), instruments.toString());

    // the entity class is only visible in the generic type of the constants: EntityType<Zombie> ZOMBIE
    Map<Object, Class<?>> classes = new HashMap<>();
    for (Field f : net.minecraft.world.entity.EntityTypes.class.getDeclaredFields())
      if (Modifier.isStatic(f.getModifiers()) && f.getGenericType() instanceof ParameterizedType p && f.getType() == EntityType.class) {
        f.setAccessible(true);
        Type a = p.getActualTypeArguments()[0];
        if (a instanceof ParameterizedType q) a = q.getRawType();
        if (a instanceof Class<?> k) classes.put(f.get(null), k);
      }
    JsonArray ents = new JsonArray();
    for (EntityType<?> t : BuiltInRegistries.ENTITY_TYPE) {
      JsonObject o = new JsonObject();
      o.addProperty("name", EntityType.getKey(t).getPath());
      o.addProperty("width", t.getWidth()); o.addProperty("height", t.getHeight());
      o.addProperty("eye", t.getDimensions().eyeHeight());
      o.addProperty("category", t.getCategory().getName());
      o.addProperty("fire_immune", t.fireImmune());
      o.addProperty("range", t.clientTrackingRange()); o.addProperty("interval", t.updateInterval());
      o.addProperty("loot", t.getDefaultLootTable().map(k -> k.identifier().getPath()).orElse(""));
      Class<?> c = classes.getOrDefault(t, Entity.class);
      o.addProperty("class", c.getSimpleName());
      JsonArray md = new JsonArray(), sup = new JsonArray();
      List<Class<?>> chain = new ArrayList<>();
      for (Class<?> k = c; k != null && k != Object.class; k = k.getSuperclass()) { chain.add(0, k); sup.add(k.getSimpleName()); }
      for (Class<?> k : chain) for (Field f : k.getDeclaredFields())
        if (f.getType() == EntityDataAccessor.class && Modifier.isStatic(f.getModifiers())) {
          f.setAccessible(true);
          EntityDataAccessor<?> a = (EntityDataAccessor<?>) f.get(null);
          JsonArray e = new JsonArray();
          e.add(a.id()); e.add(EntityDataSerializers.getSerializedId(a.serializer())); e.add(k.getSimpleName() + "." + f.getName());
          md.add(e);
        }
      o.add("supers", sup);
      o.add("metadata", md);
      if (DefaultAttributes.hasSupplier(t)) {
        AttributeSupplier s = DefaultAttributes.getSupplier((EntityType<? extends LivingEntity>) t);
        JsonObject at = new JsonObject();
        BuiltInRegistries.ATTRIBUTE.listElements().forEach(a -> { if (s.hasAttribute(a)) at.addProperty(a.key().identifier().getPath(), s.getBaseValue(a)); });
        o.add("attributes", at);
      }
      ents.add(o);
    }
    Files.writeString(out.resolve("entities.json"), ents.toString());

    JsonArray sers = new JsonArray();
    for (Field f : EntityDataSerializers.class.getDeclaredFields())
      if (EntityDataSerializer.class.isAssignableFrom(f.getType())) {
        f.setAccessible(true);
        JsonArray e = new JsonArray();
        e.add(EntityDataSerializers.getSerializedId((EntityDataSerializer<?>) f.get(null))); e.add(f.getName());
        sers.add(e);
      }
    Files.writeString(out.resolve("serializers.json"), sers.toString());
    System.exit(0);
  }

  static class BlockGetterHolder { final EmptyBlockGetter e = EmptyBlockGetter.INSTANCE; }
}
