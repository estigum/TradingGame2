# health
curl -s localhost:3000/health

# start a session for the dummy user
SID=$(curl -s -X POST localhost:3000/sessions/start \
  -H 'content-type: application/json' \
  -d '{"username":"dummy_user"}' | jq -r '._id')
echo "session: $SID"

# current session
curl -s localhost:3000/sessions/$SID | jq

# market snapshot at day 0 (100 bars)
curl -s localhost:3000/sessions/$SID/market | jq '.currentDay, (.bars|length)'

# one stock's visible history (should be 1 bar at day 0)
curl -s localhost:3000/sessions/$SID/history/NXSY | jq '.currentDay, (.bars|length)'

# advance a day
curl -s -X POST localhost:3000/sessions/$SID/advance | jq '.currentDay, (.bars|length)'

# history now has 2 bars
curl -s localhost:3000/sessions/$SID/history/NLXX | jq '(.bars|length)'
