export const note = "Mia booked the Kyoto food tour for Saturday at 6 pm.";
export const question = "What are our plans for Kyoto?";

export const plans = [
  ["Friday", "3:00 pm", "Check in at the hotel", "Near Kyoto Station"],
  ["Friday", "5:30 pm", "Walk along the Kamo River", "Meet by the bridge"],
  ["Saturday", "8:00 am", "Visit the bamboo grove", "Take the train to Arashiyama"],
  ["Saturday", "6:00 pm", "Kyoto food tour", "Booked by Mia"],
  ["Sunday", "9:30 am", "Breakfast at Nishiki Market", "Try the rolled omelet"],
  ["Sunday", "2:00 pm", "Train to Tokyo", "Seats 12A and 12B"],
].map(([day, time, plan, details], i) => ({ id: 'f_plan' + i, day, time, plan, details }));
