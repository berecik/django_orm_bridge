from django.db import migrations, models


class Migration(migrations.Migration):
    dependencies = [("nested", "0002_more")]
    operations = [migrations.AddField(model_name="item", name="b", field=models.CharField(default="", max_length=8))]
