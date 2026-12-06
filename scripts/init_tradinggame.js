// Replace use TradingGame with getSiblingDB
db = db.getSiblingDB("TradingGame");

// Drop the database if it already exists
db.dropDatabase();

// ---------- users ----------
db.createCollection("users");

db.users.insertOne({
  username: "dummy_user",
  password: "hashed_password_placeholder",
  firstName: "Dummy",
  lastName: "User",
  country: "US",
  createdAt: new Date()
});

db.users.createIndex({ username: 1 }, { unique: true });

// ---------- game_results ----------
db.createCollection("game_results");

db.game_results.createIndex({ userId: 1, loginTime: -1 });
db.game_results.createIndex({ loginTime: -1 });

const dummy = db.users.findOne({ username: "dummy_user" });

db.game_results.insertOne({
  userId: dummy._id,
  username: dummy.username,
  loginTime: new Date(),
  finalBalance: 10500.00,
  pnl: 500.00
});

// ---------- verify ----------
print("Collections:");
printjson(db.getCollectionNames());

print("Users:");
printjson(db.users.find().toArray());

print("Game results:");
printjson(db.game_results.find().toArray());
